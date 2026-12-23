mod causes;
mod provenance;

use crate::control::{self, ControlMetadata};
use crate::exp_range;
use crate::production::{self, ProductionMetadata};
use crate::reach::{self, ReachMetadata};
use crate::rebirth::{self, RebirthMetadata};
use crate::rvo::{self, RawSolve, RvoChannels, RvoMetadata, RvoRows};
use crate::selector::{self, RawSearch, SelectorMetadata, TargetChannels};
use crate::siege::{self, SiegeMetadata};
use crate::statistics::{self, StatisticsMetadata};
use crate::{
    il2cpp::{Api, Class, FieldInfo, MethodInfo, Object, StringObject, argument, object_argument},
    runtime::Runtime,
};
use jpeg_encoder::{ColorType, Encoder};
use mechcore_document::{
    BattleSkillEntry, BattleSkillRelease, ContraptionPlacement, DocumentKind, Experience,
    FIGHT_VISIBLE_ENERGY_TOWER_SKILLS, Layout, OilArea, Position, Side, Standing, StaticPlacement,
    TOWER_COUNT, UnitPlacement, battle_skill_type_from_id, chain_blueprint,
    construction_type_from_id, contraption_type_from_id, unit_type_from_id,
};
use mechcore_mcfr::{
    AttackPhase, BuffDataKind, BuffDataRef, BuffRemovedReason, BuffState, BuildingSkill,
    BuildingState, BuildingWeapon, ControlState, Domain, DurableContext, EnabledSkill, Event,
    EventPayload, GaugeI32, LiveUnitState, MotionState, ObjectKind, ObjectRef, PersonalShieldState,
    ProjectileState, QPlanar, QPose, QVec3, Rational, RebirthState, ShieldControllerState,
    ShieldDestroyedReason, ShieldRoundPolicy, ShieldSourceKind, ShieldState, SkillMachineState,
    SkillState, TerrainApplicationState, TerrainEffectClock, TerrainGridState,
    TerrainLogicLifetime, TerrainRemovedReason, TerrainState, TerrainType, TransitionEvents,
    Visibility, WeaponState, WorldSnapshot,
};
use mechcore_mcfr::{BuildingDestroyedReason, Identities, UnitDeathReason};
use mechcore_mcfr::{
    CheckedSkill, ExpRange, PoseClip, ProjectileReach, RvoNeighbour, RvoSolve, RvoVo,
    SkillAttackableCheck, TargetCandidate, TargetRefs, TargetSearch, UnitPose,
};
use mechcore_protocol::InstrumentChannel;
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet, VecDeque},
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicPtr, Ordering},
    },
};

const QUEUE_CAPACITY: usize = 4096;
/// The `Time.timeScale` a recording without video runs at. The fight advances
/// in logic ticks whatever the frame rate, and the capture hooks
/// `FightController.Update` once per tick, so the scale changes how long a
/// recording takes and nothing it records. Above it the fight is bound by the
/// game's own work per tick, not by scaled time.
const RECORDING_TIME_SCALE: f32 = 50.0;
const TIME_UNITS_PER_SECOND: u32 = 2_000;
const CAPTURE_WIDTH: u16 = 1_920;
const CAPTURE_HEIGHT: u16 = 1_080;
const CAPTURE_FRAME_RATE: i32 = 20;
const FIXED_ONE_RAW: i64 = 1_i64 << 32;

/// The Officers the two Research Center enhancement chains hand out.
///
/// In the build catalog's economy, blueprint `4` grants Officer
/// `20310` and `401` grants `20311`, while `5` grants `20300` and `501` grants
/// `20301`. A layout carries the Officer rather than the blueprint, so a
/// capture reads the chain and reports what it stands for.
const ATTACK_ENHANCEMENT_OFFICERS: [i32; 2] = [20310, 20311];
const DEFENSE_ENHANCEMENT_OFFICERS: [i32; 2] = [20300, 20301];
pub(crate) const CALIBRATION_VIEW: &str = "calibration_topdown";
pub(crate) const CALIBRATION_CAMERA_HEIGHT: f32 = 1_070.0;
pub(crate) const CALIBRATION_CAMERA_Z: f32 = -1_070.0;
pub(crate) const CALIBRATION_CAMERA_PITCH_DEGREES: f32 = 45.0;
pub(crate) const CALIBRATION_FIELD_OF_VIEW_DEGREES: f32 = 20.0;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct FixedPoint {
    pub(crate) raw: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct FixedVec2 {
    pub(crate) x: FixedPoint,
    pub(crate) y: FixedPoint,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FixedVec3 {
    x: FixedPoint,
    y: FixedPoint,
    z: FixedPoint,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NativeHitDamageInfo {
    source_team: *mut Object,
    source_skill_owner: *mut Object,
    target_actor: *mut Object,
    is_direct_hit: bool,
    is_suicide: bool,
    _padding_1a: [u8; 2],
    damage_distance: i32,
    damage: i32,
    damage_real: i32,
    hit_point: FixedVec3,
    is_special_attack: bool,
    _padding_41: [u8; 7],
    damage_provider: *mut Object,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FixedRect {
    center: FixedVec2,
    size: FixedVec2,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UnityVec3 {
    x: f32,
    y: f32,
    z: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct UnityVec2Int {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MapVector {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UnityRect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

#[derive(Clone)]
/// Rendered pixels as Unity returns them: bottom-up rows, 3 or 4 channels.
pub(crate) struct RawFrame {
    pixels: Vec<u8>,
    width: u16,
    height: u16,
    channels: usize,
}

impl RawFrame {
    /// Flip to top-down, drop any alpha, and encode. Called off the Unity main
    /// thread by the recording loop.
    pub(crate) fn encode_jpeg(&self) -> Result<Vec<u8>, String> {
        let row_bytes = usize::from(self.width) * self.channels;
        let pixels = usize::from(self.width) * usize::from(self.height);
        let mut rgb = Vec::with_capacity(pixels * 3);
        for row in self.pixels.chunks_exact(row_bytes).rev() {
            for pixel in row.chunks_exact(self.channels) {
                rgb.extend_from_slice(&pixel[..3]);
            }
        }
        let mut jpeg = Vec::new();
        Encoder::new(&mut jpeg, 90)
            .encode(&rgb, self.width, self.height, ColorType::Rgb)
            .map_err(|error| format!("cannot encode captured JPEG: {error}"))?;
        Ok(jpeg)
    }
}

/// The instrument channels a recording asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // One switch per channel, and they combine freely.
pub(crate) struct Instruments {
    target_refs: bool,
    skill_attackable_checker: bool,
    unit_pose: bool,
    pub(crate) projectile_reach: bool,
    pub(crate) exp_range: bool,
    pub(crate) target: TargetChannels,
    pub(crate) rvo: RvoChannels,
}

impl Instruments {
    pub(crate) fn of(channels: &[InstrumentChannel]) -> Self {
        Self {
            target_refs: channels.contains(&InstrumentChannel::TargetRefs),
            skill_attackable_checker: channels.contains(&InstrumentChannel::SkillAttackableChecker),
            unit_pose: channels.contains(&InstrumentChannel::UnitPose),
            projectile_reach: channels.contains(&InstrumentChannel::ProjectileReach),
            exp_range: channels.contains(&InstrumentChannel::ExpRange),
            target: TargetChannels {
                search: channels.contains(&InstrumentChannel::TargetSearch),
                candidate: channels.contains(&InstrumentChannel::TargetCandidate),
            },
            rvo: RvoChannels {
                solve: channels.contains(&InstrumentChannel::RvoSolve),
                neighbour: channels.contains(&InstrumentChannel::RvoNeighbour),
                vo: channels.contains(&InstrumentChannel::RvoVo),
            },
        }
    }
}

/// One tick's rows of each channel a recording asked for; `None` for a
/// channel it did not ask for.
#[derive(Clone, Debug, Default)]
pub(crate) struct InstrumentRows {
    pub(crate) target_refs: Option<Vec<TargetRefs>>,
    pub(crate) skill_attackable_checker: Option<Vec<SkillAttackableCheck>>,
    pub(crate) target_search: Option<Vec<TargetSearch>>,
    pub(crate) target_candidate: Option<Vec<TargetCandidate>>,
    pub(crate) rvo_solve: Option<Vec<RvoSolve>>,
    pub(crate) rvo_neighbour: Option<Vec<RvoNeighbour>>,
    pub(crate) rvo_vo: Option<Vec<RvoVo>>,
    pub(crate) unit_pose: Option<Vec<UnitPose>>,
    pub(crate) projectile_reach: Option<Vec<ProjectileReach>>,
    pub(crate) exp_range: Option<Vec<ExpRange>>,
}

#[allow(
    clippy::large_enum_variant,
    reason = "a transition is sent every tick, the initial message once"
)]
pub(crate) enum CaptureMessage {
    Initial {
        game_build: String,
        context: DurableContext,
        layout: Layout,
    },
    Transition {
        events: TransitionEvents,
        state: WorldSnapshot,
        instrument: InstrumentRows,
        terminal: bool,
        frame: Option<RawFrame>,
    },
    Settlement(mechcore_mcfr::Settlement),
    Failure(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaptureStartMode {
    TrainingGround,
    /// Armed before a headless replay is fought; records this round of it.
    Replay(i32),
}

enum PendingVisualMessage {
    Transition {
        events: TransitionEvents,
        state: WorldSnapshot,
        instrument: InstrumentRows,
        terminal: bool,
    },
}

struct VisualCapture {
    api: Api,
    camera_handle: u32,
    camera_transform_handle: u32,
    controlled_handles: [u32; 4],
    original_controlled_enabled: [bool; 4],
    texture_handle: u32,
    screen_class: usize,
    application_class: usize,
    set_resolution: usize,
    destroy_immediate: usize,
    width: u16,
    height: u16,
    original_screen_width: i32,
    original_screen_height: i32,
    original_fullscreen: bool,
    original_target_frame_rate: i32,
    original_camera_position: UnityVec3,
    original_camera_euler_angles: UnityVec3,
    original_camera_orthographic: bool,
    original_camera_orthographic_size: f32,
    original_camera_field_of_view: f32,
    original_camera_far_clip_plane: f32,
}

#[derive(Default)]
pub(crate) struct Metadata {
    projectile_system_class: usize,
    range_item_system_class: usize,
    fight_ground_fire_class: usize,
    advanced_energy_shield_system_class: usize,
    energy_shield_contraption_class: usize,
    commander_energy_shield_class: usize,
    fight_energy_shield_class: usize,
    owner_advanced_shield_class: usize,
    spawned_temporary_shield_class: usize,
    fight_team_buildings: usize,
    fight_team_constructions: usize,
    projectile_controllers: usize,
    projectile_in_energy_shields: usize,
    projectile_move_range: usize,
    range_item_affected_units: usize,
    range_item_affected_unit_times: usize,
    range_item_effect_time_duration: usize,
    range_item_time: usize,
    range_item_life_time: usize,
    ground_fire_time: usize,
    ground_fire_life_time: usize,
    grid_position_x: usize,
    grid_position_y: usize,
    grid_rows: usize,
    grid_size: usize,
    motion_fsm: usize,
    motion_idle_state_class: usize,
    motion_move_state_class: usize,
    motion_attack_state_class: usize,
    motion_stop_state_class: usize,
    motion_transition_state_class: usize,
    fight_mech_lock_target: usize,
    fight_mech_body: usize,
    fight_skill_class: Option<usize>,
    fight_skill_lock_target: Option<usize>,
    fight_skill_attack_target: Option<usize>,
    skill_state_fields: Option<SkillStateFields>,
    checker: Option<CheckerMetadata>,
    checker_error: Option<String>,
    pub(crate) selector: Option<SelectorMetadata>,
    statistics: Option<StatisticsMetadata>,
    production: ProductionMetadata,
    siege: SiegeMetadata,
    selector_error: Option<String>,
    pub(crate) rvo: Option<RvoMetadata>,
    rvo_error: Option<String>,
    pub(crate) reach: Option<ReachMetadata>,
    reach_error: Option<String>,
    control: ControlMetadata,
    rebirth: RebirthMetadata,
    exp_range: bool,
    exp_range_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RawCheckerSkillView {
    lock_target: usize,
    attack_target: usize,
    skill_state: Option<String>,
    skill_attack_phase: Option<&'static str>,
    attack_time: Option<i32>,
    attack_interval: Option<i32>,
    perform_count: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OpenCheckerCall {
    invocation_ordinal: u64,
    source_actor: usize,
    skill: usize,
    is_attacking_check: bool,
    before: RawCheckerSkillView,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CompletedCheckerCall {
    entry: OpenCheckerCall,
    after: RawCheckerSkillView,
    check_return: bool,
}

/// The fields the `Check` hook reads, resolved once.
#[derive(Clone, Copy, Debug)]
struct CheckerMetadata {
    checker_skill: usize,
    skill_owner: usize,
}

#[derive(Default)]
#[allow(clippy::struct_excessive_bools)] // The booleans mirror independent native hook boundaries.
pub(crate) struct CaptureState {
    availability: Option<String>,
    pub(crate) metadata: Metadata,
    pub(crate) instruments: Instruments,
    pub(crate) armed: bool,
    initialized: bool,
    entered_fighting: bool,
    /// The `Time.timeScale` found when a sped-up recording was armed, put
    /// back when it ends; `None` when this recording does not scale time.
    restore_time_scale: Option<f32>,
    replay_round: Option<i32>,
    await_replay_deployment: bool,
    last_native_tick: Option<u64>,
    native_tick_step: Option<u64>,
    deployment_layout: Option<Layout>,
    /// Each side's unit allocator as the replayed round opened, read once it
    /// entered that round's deployment, before its decisions replay.
    opening_next_units: Option<[i32; 2]>,
    queue: VecDeque<CaptureMessage>,
    settlement_scores: [Option<i32>; 2],
    pub(crate) unit_ids: BTreeMap<usize, u64>,
    pub(crate) building_ids: BTreeMap<usize, u64>,
    pub(crate) projectile_ids: BTreeMap<usize, u64>,
    /// The dealing slot captured at release, retained while the projectile
    /// flies even if its owner's extra skill is removed after death.
    projectile_skill_slots: BTreeMap<u64, Option<u16>>,
    shield_ids: BTreeMap<usize, u64>,
    shield_ids_finalized: bool,
    provenance: provenance::Bindings,
    terrain_ids: BTreeMap<usize, u64>,
    live_shield_pointers: BTreeSet<usize>,
    retired_shield_pointers: BTreeSet<usize>,
    shield_last_states: BTreeMap<usize, ShieldState>,
    /// Creation entries inside this tick, including shields no boundary sees.
    shield_births: Vec<ShieldBirth>,
    live_terrain_pointers: BTreeSet<usize>,
    /// Creation entries inside this tick, including terrains removed before snapshot.
    terrain_births: Vec<TerrainBirth>,
    /// Removal entries inside this tick, from `RangeItem.Remove`.
    terrain_removals: Vec<TerrainRemoval>,
    /// Why each shield left the build's collection, by pointer, as its
    /// destruction entry point saw it; read when a snapshot finds it gone.
    shield_removal_reasons: BTreeMap<usize, ShieldDestroyedReason>,
    terrain_last_states: BTreeMap<usize, TerrainState>,
    pending_projectile_absorptions: BTreeMap<u64, ObjectRef>,
    /// Absorptions by a shield that took damage before any snapshot saw it,
    /// by the shield's native pointer.
    pending_projectile_absorption_pointers: BTreeMap<u64, usize>,
    original_unit_teams: BTreeMap<usize, u32>,
    pub(crate) object_teams: BTreeMap<ObjectRef, u32>,
    pub(crate) emitted_deaths: BTreeSet<ObjectRef>,
    last_damage_sources: BTreeMap<ObjectRef, DamageAttribution>,
    pub(crate) formation_ids: BTreeMap<usize, u64>,
    /// Each formation's side, from its first unit's original team.
    pub(crate) formation_teams: BTreeMap<u64, u32>,
    next_unit_id: u64,
    next_building_id: u64,
    next_projectile_id: u64,
    next_shield_id: u64,
    next_terrain_id: u64,
    next_formation_id: u64,
    next_checker_invocation_ordinal: u64,
    /// This tick's target searches, in the order they returned.
    pub(crate) target_searches: Vec<RawSearch>,
    pub(crate) in_update: bool,
    traces: Vec<NativeTrace>,
    /// This tick's RVO solves, and the unit or building behind each RVO
    /// agent a solve has named.
    pub(crate) rvo_solves: Vec<RawSolve>,
    pub(crate) rvo_agent_owners: BTreeMap<usize, ObjectRef>,
    open_checker_calls: BTreeMap<u64, OpenCheckerCall>,
    completed_checker_calls: Vec<CompletedCheckerCall>,
    /// This tick's projectile reach checks, in the order they were asked.
    pub(crate) projectile_reaches: Vec<ProjectileReach>,
    /// This tick's searches for the formations sharing a kill, in order.
    pub(crate) exp_ranges: Vec<ExpRange>,
    visual: Option<VisualCapture>,
    pending_visual: Option<PendingVisualMessage>,
    render_completed: bool,
}

impl CaptureState {
    fn reset_session(&mut self) {
        self.armed = false;
        self.initialized = false;
        self.settlement_scores = [None, None];
        self.entered_fighting = false;
        self.restore_time_scale = None;
        self.replay_round = None;
        self.await_replay_deployment = false;
        self.last_native_tick = None;
        self.native_tick_step = None;
        self.deployment_layout = None;
        self.opening_next_units = None;
        self.instruments = Instruments::default();
        rvo::arm(RvoChannels::default());
        reach::arm(false);
        self.projectile_reaches.clear();
        exp_range::arm(false);
        self.exp_ranges.clear();
        self.rvo_solves.clear();
        self.rvo_agent_owners.clear();
        self.queue.clear();
        self.unit_ids.clear();
        self.building_ids.clear();
        self.projectile_ids.clear();
        self.projectile_skill_slots.clear();
        self.shield_ids.clear();
        self.shield_ids_finalized = false;
        self.provenance = provenance::Bindings::default();
        self.terrain_ids.clear();
        self.live_shield_pointers.clear();
        self.retired_shield_pointers.clear();
        self.shield_last_states.clear();
        self.shield_births.clear();
        self.live_terrain_pointers.clear();
        self.terrain_births.clear();
        self.terrain_removals.clear();
        self.shield_removal_reasons.clear();
        self.terrain_last_states.clear();
        self.pending_projectile_absorptions.clear();
        self.pending_projectile_absorption_pointers.clear();
        self.original_unit_teams.clear();
        self.object_teams.clear();
        self.emitted_deaths.clear();
        self.last_damage_sources.clear();
        self.formation_ids.clear();
        self.formation_teams.clear();
        self.next_unit_id = 1;
        self.next_building_id = 1;
        self.next_projectile_id = 1;
        self.next_shield_id = 1;
        self.next_terrain_id = 1;
        self.next_formation_id = 1;
        self.next_checker_invocation_ordinal = 0;
        selector::arm(TargetChannels::default());
        self.target_searches.clear();
        self.in_update = false;
        self.traces.clear();
        self.open_checker_calls.clear();
        self.completed_checker_calls.clear();
        self.visual = None;
        self.pending_visual = None;
        self.render_completed = false;
    }

    fn push(&mut self, message: CaptureMessage) -> Result<(), String> {
        if self.queue.len() >= QUEUE_CAPACITY {
            self.armed = false;
            return Err("capture queue overflowed before MCFR writer drained it".into());
        }
        self.queue.push_back(message);
        Ok(())
    }

    pub(crate) fn fail(&mut self, reason: String) {
        self.armed = false;
        if self.queue.len() < QUEUE_CAPACITY {
            self.queue.push_back(CaptureMessage::Failure(reason));
        }
    }
}

impl VisualCapture {
    #[allow(clippy::too_many_lines)]
    fn new(runtime: &Runtime) -> Result<Self, String> {
        let api = runtime.api;
        let screen_class = api
            .class("UnityEngine.CoreModule.dll", "UnityEngine", "Screen")
            .map_err(|error| error.to_string())?;
        let application_class = api
            .class("UnityEngine.CoreModule.dll", "UnityEngine", "Application")
            .map_err(|error| error.to_string())?;
        let original_target_frame_rate = api
            .invoke_static(application_class, "get_targetFrameRate", &mut [])
            .and_then(|value| api.unbox::<i32>(value, "Application.targetFrameRate"))
            .map_err(|error| error.to_string())?;
        let (original_screen_width, original_screen_height, original_fullscreen) =
            screen_state(api, screen_class)?;
        if original_screen_width <= 0 || original_screen_height <= 0 {
            return Err("screen dimensions must be positive".into());
        }
        let set_resolution = api
            .class_method_with_parameter_types(
                screen_class,
                "SetResolution",
                &["System.Int32", "System.Int32", "System.Boolean"],
            )
            .map_err(|error| error.to_string())?;
        let camera_class = api
            .class("UnityEngine.CoreModule.dll", "UnityEngine", "Camera")
            .map_err(|error| error.to_string())?;
        let camera = api
            .invoke_static(camera_class, "get_main", &mut [])
            .map_err(|error| error.to_string())?;
        if camera.is_null() {
            return Err("Unity main camera is unavailable".into());
        }
        let camera_transform = api
            .invoke(camera, "get_transform", &mut [])
            .map_err(|error| error.to_string())?;
        if camera_transform.is_null() {
            return Err("Unity main camera transform is unavailable".into());
        }
        let original_camera_position = api
            .invoke_value::<UnityVec3>(camera_transform, "get_position", &mut [])
            .map_err(|error| error.to_string())?;
        let original_camera_euler_angles = api
            .invoke_value::<UnityVec3>(camera_transform, "get_eulerAngles", &mut [])
            .map_err(|error| error.to_string())?;
        let original_camera_orthographic = api
            .invoke_value::<bool>(camera, "get_orthographic", &mut [])
            .map_err(|error| error.to_string())?;
        let original_camera_orthographic_size = api
            .invoke_value::<f32>(camera, "get_orthographicSize", &mut [])
            .map_err(|error| error.to_string())?;
        let original_camera_field_of_view = api
            .invoke_value::<f32>(camera, "get_fieldOfView", &mut [])
            .map_err(|error| error.to_string())?;
        let original_camera_far_clip_plane = api
            .invoke_value::<f32>(camera, "get_farClipPlane", &mut [])
            .map_err(|error| error.to_string())?;
        let (controlled, original_controlled_enabled) = controlled_camera_behaviours(api)?;
        let destroy_immediate = destroy_immediate_method(api)? as usize;
        let [
            camera_handle,
            camera_transform_handle,
            brain,
            horizontal,
            orbit,
            zoom,
        ] = gc_handles(
            api,
            [
                camera,
                camera_transform,
                controlled[0],
                controlled[1],
                controlled[2],
                controlled[3],
            ],
        )?;
        let capture = Self {
            api,
            camera_handle,
            camera_transform_handle,
            controlled_handles: [brain, horizontal, orbit, zoom],
            original_controlled_enabled,
            texture_handle: 0,
            screen_class: screen_class as usize,
            application_class: application_class as usize,
            set_resolution: set_resolution as usize,
            destroy_immediate,
            width: 0,
            height: 0,
            original_screen_width,
            original_screen_height,
            original_fullscreen,
            original_target_frame_rate,
            original_camera_position,
            original_camera_euler_angles,
            original_camera_orthographic,
            original_camera_orthographic_size,
            original_camera_field_of_view,
            original_camera_far_clip_plane,
        };
        let setup = capture.configure();
        if let Err(error) = setup {
            return match capture.restore(true) {
                Ok(()) => Err(error),
                Err(restore) => Err(format!("{error}; cannot restore capture state: {restore}")),
            };
        }
        Ok(capture)
    }

    fn configure(&self) -> Result<(), String> {
        self.set_target_frame_rate(CAPTURE_FRAME_RATE)
            .and_then(|()| {
                self.set_screen_resolution(
                    i32::from(CAPTURE_WIDTH),
                    i32::from(CAPTURE_HEIGHT),
                    false,
                )
            })
            .and_then(|()| self.apply_calibration())
    }

    fn apply_calibration(&self) -> Result<(), String> {
        let mut disabled = false;
        for handle in self.controlled_handles {
            let controller = self
                .api
                .gc_handle_target(handle)
                .map_err(|error| error.to_string())?;
            self.api
                .invoke_void(controller, "set_enabled", &mut [argument(&mut disabled)])
                .map_err(|error| error.to_string())?;
        }
        let camera = self
            .api
            .gc_handle_target(self.camera_handle)
            .map_err(|error| error.to_string())?;
        let transform = self
            .api
            .gc_handle_target(self.camera_transform_handle)
            .map_err(|error| error.to_string())?;
        let mut position = UnityVec3 {
            x: 0.0,
            y: CALIBRATION_CAMERA_HEIGHT,
            z: CALIBRATION_CAMERA_Z,
        };
        let mut rotation = UnityVec3 {
            x: CALIBRATION_CAMERA_PITCH_DEGREES,
            y: 0.0,
            z: 0.0,
        };
        let mut orthographic = false;
        let mut field_of_view = CALIBRATION_FIELD_OF_VIEW_DEGREES;
        let mut far_clip_plane = 4_000.0_f32;
        self.api
            .invoke_void(transform, "set_position", &mut [argument(&mut position)])
            .and_then(|()| {
                self.api
                    .invoke_void(transform, "set_eulerAngles", &mut [argument(&mut rotation)])
            })
            .and_then(|()| {
                self.api.invoke_void(
                    camera,
                    "set_orthographic",
                    &mut [argument(&mut orthographic)],
                )
            })
            .and_then(|()| {
                self.api.invoke_void(
                    camera,
                    "set_fieldOfView",
                    &mut [argument(&mut field_of_view)],
                )
            })
            .and_then(|()| {
                self.api.invoke_void(
                    camera,
                    "set_farClipPlane",
                    &mut [argument(&mut far_clip_plane)],
                )
            })
            .map_err(|error| error.to_string())
    }

    /// Read the rendered pixels. Conversion and JPEG encoding deliberately
    /// happen on the consumer thread; doing them here blocked the render
    /// barrier and dominated per-frame cost.
    fn frame(&mut self) -> Result<RawFrame, String> {
        self.ensure_capture_texture()?;
        let texture = self
            .api
            .gc_handle_target(self.texture_handle)
            .map_err(|error| error.to_string())?;
        let mut source = UnityRect {
            x: 0.0,
            y: 0.0,
            width: f32::from(self.width),
            height: f32::from(self.height),
        };
        let mut destination_x = 0_i32;
        let mut destination_y = 0_i32;
        let mut recalculate_mipmaps = false;
        self.api
            .invoke_void(
                texture,
                "ReadPixels",
                &mut [
                    argument(&mut source),
                    argument(&mut destination_x),
                    argument(&mut destination_y),
                    argument(&mut recalculate_mipmaps),
                ],
            )
            .map_err(|error| error.to_string())?;
        let mut update_mipmaps = false;
        let mut make_no_longer_readable = false;
        self.api
            .invoke_void(
                texture,
                "Apply",
                &mut [
                    argument(&mut update_mipmaps),
                    argument(&mut make_no_longer_readable),
                ],
            )
            .map_err(|error| error.to_string())?;
        let raw = self
            .api
            .invoke(texture, "GetRawTextureData", &mut [])
            .and_then(|bytes| self.api.byte_array(bytes))
            .map_err(|error| error.to_string());
        let width = self.width;
        let height = self.height;
        let raw = raw?;
        let pixels = usize::from(width)
            .checked_mul(usize::from(height))
            .ok_or("captured image dimensions overflow")?;
        let channels = raw
            .len()
            .checked_div(pixels)
            .filter(|channels| pixels * channels == raw.len() && matches!(channels, 3 | 4))
            .ok_or_else(|| {
                format!(
                    "unsupported captured texture layout: {} bytes for {width}x{height}",
                    raw.len()
                )
            })?;
        Ok(RawFrame {
            pixels: raw,
            width,
            height,
            channels,
        })
    }

    fn restore(mut self, restore_camera: bool) -> Result<(), String> {
        let texture_result = self.destroy_texture();
        let camera_result = if restore_camera {
            self.restore_camera_and_controls()
        } else {
            Ok(())
        };
        let resolution_result = self.set_screen_resolution(
            self.original_screen_width,
            self.original_screen_height,
            self.original_fullscreen,
        );
        let frame_rate_result = self.set_target_frame_rate(self.original_target_frame_rate);
        self.api.free_gc_handle(self.camera_handle);
        self.api.free_gc_handle(self.camera_transform_handle);
        for handle in self.controlled_handles {
            self.api.free_gc_handle(handle);
        }
        if self.texture_handle != 0 {
            self.api.free_gc_handle(self.texture_handle);
        }
        self.texture_handle = 0;
        let failures: Vec<_> = [
            texture_result,
            camera_result,
            resolution_result,
            frame_rate_result,
        ]
        .into_iter()
        .filter_map(Result::err)
        .collect();
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }

    fn destroy_texture(&self) -> Result<(), String> {
        if self.texture_handle == 0 {
            return Ok(());
        }
        let texture = self
            .api
            .gc_handle_target(self.texture_handle)
            .map_err(|error| error.to_string())?;
        let mut allow_destroying_assets = false;
        self.api
            .invoke_raw(
                self.destroy_immediate as *const MethodInfo,
                ptr::null_mut(),
                &mut [
                    object_argument(texture),
                    argument(&mut allow_destroying_assets),
                ],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn ensure_capture_texture(&mut self) -> Result<(), String> {
        if self.texture_handle != 0 {
            return Ok(());
        }
        let screen_class = self.screen_class as *mut crate::il2cpp::Class;
        let width = self
            .api
            .invoke_static(screen_class, "get_width", &mut [])
            .and_then(|value| self.api.unbox::<i32>(value, "Screen.width"))
            .map_err(|error| error.to_string())?;
        let height = self
            .api
            .invoke_static(screen_class, "get_height", &mut [])
            .and_then(|value| self.api.unbox::<i32>(value, "Screen.height"))
            .map_err(|error| error.to_string())?;
        if (width, height) != (i32::from(CAPTURE_WIDTH), i32::from(CAPTURE_HEIGHT)) {
            return Err(format!(
                "capture resolution did not settle at {CAPTURE_WIDTH}x{CAPTURE_HEIGHT}: {width}x{height}"
            ));
        }
        let texture_class = self
            .api
            .class("UnityEngine.CoreModule.dll", "UnityEngine", "Texture2D")
            .map_err(|error| error.to_string())?;
        let texture =
            create_capture_texture(self.api, texture_class, CAPTURE_WIDTH, CAPTURE_HEIGHT)?;
        self.texture_handle = self
            .api
            .gc_handle(texture)
            .map_err(|error| error.to_string())?;
        self.width = CAPTURE_WIDTH;
        self.height = CAPTURE_HEIGHT;
        Ok(())
    }

    fn set_screen_resolution(
        &self,
        mut width: i32,
        mut height: i32,
        mut fullscreen: bool,
    ) -> Result<(), String> {
        self.api
            .invoke_raw(
                self.set_resolution as *const MethodInfo,
                ptr::null_mut(),
                &mut [
                    argument(&mut width),
                    argument(&mut height),
                    argument(&mut fullscreen),
                ],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn set_target_frame_rate(&self, mut frame_rate: i32) -> Result<(), String> {
        self.api
            .invoke_static(
                self.application_class as *mut crate::il2cpp::Class,
                "set_targetFrameRate",
                &mut [argument(&mut frame_rate)],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn restore_camera_and_controls(&self) -> Result<(), String> {
        let camera = self
            .api
            .gc_handle_target(self.camera_handle)
            .map_err(|error| error.to_string())?;
        let transform = self
            .api
            .gc_handle_target(self.camera_transform_handle)
            .map_err(|error| error.to_string())?;
        let mut position = self.original_camera_position;
        let mut rotation = self.original_camera_euler_angles;
        let mut orthographic = self.original_camera_orthographic;
        let mut orthographic_size = self.original_camera_orthographic_size;
        let mut field_of_view = self.original_camera_field_of_view;
        let mut far_clip_plane = self.original_camera_far_clip_plane;
        self.api
            .invoke_void(transform, "set_position", &mut [argument(&mut position)])
            .and_then(|()| {
                self.api
                    .invoke_void(transform, "set_eulerAngles", &mut [argument(&mut rotation)])
            })
            .and_then(|()| {
                self.api.invoke_void(
                    camera,
                    "set_orthographic",
                    &mut [argument(&mut orthographic)],
                )
            })
            .and_then(|()| {
                self.api.invoke_void(
                    camera,
                    "set_orthographicSize",
                    &mut [argument(&mut orthographic_size)],
                )
            })
            .and_then(|()| {
                self.api.invoke_void(
                    camera,
                    "set_fieldOfView",
                    &mut [argument(&mut field_of_view)],
                )
            })
            .and_then(|()| {
                self.api.invoke_void(
                    camera,
                    "set_farClipPlane",
                    &mut [argument(&mut far_clip_plane)],
                )
            })
            .map_err(|error| error.to_string())?;
        for (index, handle) in self.controlled_handles.iter().copied().enumerate() {
            let controller = self
                .api
                .gc_handle_target(handle)
                .map_err(|error| error.to_string())?;
            let mut enabled = self.original_controlled_enabled[index];
            self.api
                .invoke_void(controller, "set_enabled", &mut [argument(&mut enabled)])
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

fn controlled_camera_behaviours(api: Api) -> Result<([*mut Object; 4], [bool; 4]), String> {
    let manual_camera_class = api
        .class("GRClient.dll", "GameRiver.Client", "GROverAllManualCam")
        .map_err(|error| error.to_string())?;
    let manual_camera = api
        .find_object_of_class(manual_camera_class)
        .map_err(|error| error.to_string())?;
    let horizontal = api
        .invoke(
            manual_camera,
            "GetHorizontalCameraMovementController",
            &mut [],
        )
        .map_err(|error| error.to_string())?;
    let orbit = api
        .invoke(manual_camera, "GetOrbitCameraController", &mut [])
        .map_err(|error| error.to_string())?;
    let zoom = api
        .invoke(manual_camera, "GetZoomCameraController", &mut [])
        .map_err(|error| error.to_string())?;
    let brain_class = api
        .class("Cinemachine.dll", "Cinemachine", "CinemachineBrain")
        .map_err(|error| error.to_string())?;
    let brain = api
        .find_object_of_class(brain_class)
        .map_err(|error| error.to_string())?;
    let controlled = [brain, horizontal, orbit, zoom];
    if controlled.iter().any(|object| object.is_null()) {
        return Err("one or more native camera controllers are unavailable".into());
    }
    let mut enabled = [false; 4];
    for (index, object) in controlled.iter().copied().enumerate() {
        enabled[index] = api
            .invoke_value::<bool>(object, "get_enabled", &mut [])
            .map_err(|error| error.to_string())?;
    }
    Ok((controlled, enabled))
}

fn destroy_immediate_method(api: Api) -> Result<*const MethodInfo, String> {
    let object = api
        .class("UnityEngine.CoreModule.dll", "UnityEngine", "Object")
        .map_err(|error| error.to_string())?;
    api.method(object, "DestroyImmediate", 2)
        .map_err(|error| error.to_string())
}

fn gc_handles<const N: usize>(api: Api, objects: [*mut Object; N]) -> Result<[u32; N], String> {
    let mut handles = [0_u32; N];
    for (index, object) in objects.into_iter().enumerate() {
        match api.gc_handle(object) {
            Ok(handle) => handles[index] = handle,
            Err(error) => {
                for handle in handles {
                    api.free_gc_handle(handle);
                }
                return Err(error.to_string());
            }
        }
    }
    Ok(handles)
}

fn screen_state(api: Api, screen: *mut crate::il2cpp::Class) -> Result<(i32, i32, bool), String> {
    let width = api
        .invoke_static(screen, "get_width", &mut [])
        .and_then(|value| api.unbox::<i32>(value, "Screen.width"))
        .map_err(|error| error.to_string())?;
    let height = api
        .invoke_static(screen, "get_height", &mut [])
        .and_then(|value| api.unbox::<i32>(value, "Screen.height"))
        .map_err(|error| error.to_string())?;
    let fullscreen = api
        .invoke_static(screen, "get_fullScreen", &mut [])
        .and_then(|value| api.unbox::<bool>(value, "Screen.fullScreen"))
        .map_err(|error| error.to_string())?;
    Ok((width, height, fullscreen))
}

fn create_capture_texture(
    api: Api,
    texture_class: *mut crate::il2cpp::Class,
    width: u16,
    height: u16,
) -> Result<*mut Object, String> {
    let texture = api
        .allocate_object(texture_class)
        .map_err(|error| error.to_string())?;
    let constructor = api
        .method_with_parameter_types(
            texture,
            ".ctor",
            &[
                "System.Int32",
                "System.Int32",
                "UnityEngine.TextureFormat",
                "System.Boolean",
            ],
        )
        .map_err(|error| error.to_string())?;
    let mut texture_width = i32::from(width);
    let mut texture_height = i32::from(height);
    let mut rgb24 = 3_i32;
    let mut mip_chain = false;
    api.invoke_raw(
        constructor,
        texture.cast(),
        &mut [
            argument(&mut texture_width),
            argument(&mut texture_height),
            argument(&mut rgb24),
            argument(&mut mip_chain),
        ],
    )
    .map_err(|error| error.to_string())?;
    Ok(texture)
}

static CAPTURE: OnceLock<Mutex<CaptureState>> = OnceLock::new();
static RUNTIME: AtomicPtr<Runtime> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_UPDATE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_MATCH_UPDATE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_PLAYER_FINISH_DEPLOY: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_ENTER_DEPLOYMENT_AFTER: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_POST_RENDER: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_PROJECTILE_CREATE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_PROJECTILE_ADD: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_PROJECTILE_DESTROY: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_DAMAGE_PERFORM: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_FIGHT_ACTOR_REDUCE_LIFE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_FIGHT_CONTROLLER_ON_ACTOR_HITTED: AtomicPtr<c_void> =
    AtomicPtr::new(ptr::null_mut());
static ORIGINAL_ADVANCED_SHIELD_DAMAGE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_FIGHT_MECH_ON_DEAD: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_FIGHT_CRYSTAL_ON_DEAD: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_FIGHT_CONTROLLER_CREATE_MECH: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_CALCULATE_RESULT: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_CALCULATE_SCORE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_FIGHT_ACTOR_ADD_LIFE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_FIGHT_CONSTRUCTION_ADD_LIFE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_SHIELD_MANAGER_DESTROY: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_SHIELD_MANAGER_CREATE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_RANGE_ITEM_REMOVE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_RANGE_ITEM_CONTROLLER_EXIT_FIGHT: AtomicPtr<c_void> =
    AtomicPtr::new(ptr::null_mut());
static ORIGINAL_BUFF_MANAGER_ADD: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_BUFF_RESET: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_BUFF_MANAGER_REMOVE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_BUFF_MANAGER_REMOVE_DATA: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_BUFF_MANAGER_REMOVE_EFFECT: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_BUFF_MANAGER_CLEAR_DISABLED: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_BUFF_MANAGER_CLEAR: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIGINAL_CHECKER_CHECK: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
thread_local! {
    static ACTIVE_PROJECTILE_CHANNEL: Cell<Option<(usize, i32)>> = const { Cell::new(None) };
    static ACTIVE_DAMAGE_CONTEXT: Cell<Option<DamageContext>> = const { Cell::new(None) };
    /// Inside `RangeItemController.OnExitFight`, where terrain leaves as its
    /// rounds run out.
    static EXITING_FIGHT: Cell<bool> = const { Cell::new(false) };
    /// The `BuffManager` method, if any, a buff is being removed under.
    static BUFF_REMOVAL_SCOPE: Cell<Option<BuffRemovedReason>> = const { Cell::new(None) };
}

#[derive(Clone, Copy, Default)]
struct DamageContext {
    source: Option<provenance::Cause>,
    source_team_id: Option<u32>,
    provider: Option<ObjectRef>,
    /// The index of the skill that dealt the hit in its owner's skills.
    skill_slot: Option<u16>,
}

impl DamageContext {
    /// The projectile that carried the hit, if one did.
    fn projectile(self) -> Option<ObjectRef> {
        self.provider
            .filter(|provider| provider.kind == ObjectKind::Projectile)
    }
}

#[derive(Clone, Copy, Default)]
struct DamageAttribution {
    source: Option<provenance::Cause>,
    source_team_id: Option<u32>,
}

enum NativeTrace {
    BattleSkillResolved {
        skill_id: u64,
        team_id: u32,
        sub_index: u32,
        position: QVec3,
        radius: i64,
        interrupted_by: usize,
    },
    UnitTeamChanged {
        unit: usize,
        previous_team_id: u32,
        new_team_id: u32,
    },
    ProjectileReleased {
        projectile_id: u64,
        owner: usize,
        target: usize,
        skill_slot: Option<u16>,
        weapon_index: Option<i32>,
    },
    ProjectileRemoved {
        projectile_id: u64,
        owner: usize,
        target: usize,
        position: QVec3,
        intercepted: bool,
        absorbed_by: Option<ObjectRef>,
        /// A shield no snapshot had seen when it absorbed the projectile.
        absorbed_by_pointer: Option<usize>,
    },
    Damage {
        source: Option<provenance::Cause>,
        source_team_id: Option<u32>,
        target: ObjectRef,
        amount: i32,
        projectile: Option<ObjectRef>,
        skill_slot: Option<u16>,
    },
    /// Damage to an object that joined the fight this tick, before any
    /// snapshot numbered it, resolved once the tick's snapshot has.
    DamageUnresolved {
        source: Option<provenance::Cause>,
        source_team_id: Option<u32>,
        target: usize,
        amount: i32,
        projectile: Option<ObjectRef>,
        skill_slot: Option<u16>,
    },
    ShieldCreated {
        shield_id: u64,
        team_id: u32,
        source_kind: ShieldSourceKind,
        position: QVec3,
    },
    ShieldDestroyed {
        shield_id: u64,
        position: QVec3,
        reason: ShieldDestroyedReason,
    },
    TerrainCreated {
        terrain_id: u64,
        team_id: Option<u32>,
        terrain_type: TerrainType,
        position: QVec3,
        radius: i64,
    },
    TerrainRemoved {
        terrain_id: u64,
        position: QVec3,
        reason: TerrainRemovedReason,
    },
    UnitDied {
        reason: UnitDeathReason,
        unit_id: u64,
        position: QVec3,
        source: Option<provenance::Cause>,
        source_team_id: Option<u32>,
    },
    /// The death of a unit no snapshot has numbered, which joined the fight
    /// and left it within one tick.
    UnitDiedUnresolved {
        reason: UnitDeathReason,
        unit: usize,
        position: QVec3,
        source: Option<provenance::Cause>,
        source_team_id: Option<u32>,
    },
    BuildingDestroyed {
        reason: BuildingDestroyedReason,
        attribution: DamageAttribution,
        building_id: u64,
        position: QVec3,
    },
    /// A unit that joined the fight within the tick, numbered by the tick's
    /// snapshot, or with the fleeting units when the snapshot does not hold
    /// it. Its identity remains available to later statistics even if it
    /// dies before any snapshot holds it.
    UnitCreated {
        unit: usize,
        team_id: u32,
        unit_type_id: u32,
        origin: provenance::Birth,
        level: u32,
        position: QVec3,
    },
    /// Life an actor gained, clamped at its full life.
    Healing { target: usize, amount: i32 },
    BuffApplied {
        target: usize,
        source: usize,
        applied_by: Option<provenance::Cause>,
        source_team_id: Option<u32>,
        buff_id: u32,
        duration: i32,
    },
    BuffRemoved {
        target: usize,
        buff_id: u32,
        reason: BuffRemovedReason,
    },
}

/// The IL2CPP API of the running adapter, once it has one.
pub(crate) fn runtime_api() -> Option<Api> {
    let runtime = RUNTIME.load(Ordering::Acquire);
    // SAFETY: the runtime is boxed for the adapter process lifetime.
    (!runtime.is_null()).then(|| unsafe { (*runtime).api })
}

pub(crate) fn capture_state() -> &'static Mutex<CaptureState> {
    CAPTURE.get_or_init(|| Mutex::new(CaptureState::default()))
}

pub(crate) fn initialize(runtime: &mut Runtime) {
    RUNTIME.store(ptr::from_mut(runtime), Ordering::Release);
    let result = initialize_inner(runtime);
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match result {
        Ok(metadata) => {
            state.metadata = metadata;
            state.availability = None;
        }
        Err(error) => state.availability = Some(error),
    }
}

#[allow(clippy::too_many_lines)]
fn initialize_inner(runtime: &Runtime) -> Result<Metadata, String> {
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    return Err("logic-tick recording is supported only by the macOS aarch64 adapter".into());

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let api = runtime.api;
        let fight = api
            .class("GRFight.dll", "GameRiver.Fight", "FightController")
            .map_err(|error| error.to_string())?;
        let update = api
            .method(fight, "Update", 0)
            .map_err(|error| error.to_string())?;
        let match_client = api
            .class("GRClient.dll", "GameRiver.Client", "MatchClient")
            .map_err(|error| error.to_string())?;
        let match_update = api
            .method(match_client, "Update", 0)
            .map_err(|error| error.to_string())?;
        let player_finish_deploy = api
            .class("GRCore.dll", "GameRiver", "PlayerController")
            .and_then(|class| api.method(class, "FinishDeploy", 0))
            .map_err(|error| error.to_string())?;
        let enter_deployment_after = api
            .class("GRClient.dll", "GameRiver.Client", "BattleSystem")
            .and_then(|class| api.method(class, "OnEnterDeploymentAfter", 0))
            .map_err(|error| error.to_string())?;
        let camera = api
            .class("UnityEngine.CoreModule.dll", "UnityEngine", "Camera")
            .map_err(|error| error.to_string())?;
        let post_render = api
            .method(camera, "FireOnPostRender", 1)
            .map_err(|error| error.to_string())?;
        let projectile_system = api
            .class("GRFight.dll", "GameRiver.Fight", "ProjectileSystem")
            .map_err(|error| error.to_string())?;
        let range_item_system = api
            .class("GRFight.dll", "GameRiver.Fight", "RangeItemSystem")
            .map_err(|error| error.to_string())?;
        let range_item_controller = api
            .class("GRFight.dll", "GameRiver.Fight", "RangeItemController")
            .map_err(|error| error.to_string())?;
        let range_item = api
            .class("GRFight.dll", "GameRiver.Fight", "RangeItem")
            .map_err(|error| error.to_string())?;
        let fight_ground_fire = api
            .class("GRFight.dll", "GameRiver.Fight", "FightGroundFire")
            .map_err(|error| error.to_string())?;
        let grid_block = api
            .class("GRFight.dll", "GameRiver.Fight", "GridBlockInt")
            .map_err(|error| error.to_string())?;
        let advanced_energy_shield_system = api
            .class(
                "GRFight.dll",
                "GameRiver.Fight",
                "AdvancedEnergyShieldSystem",
            )
            .map_err(|error| error.to_string())?;
        let energy_shield_contraption = api
            .class("GRCore.dll", "GameRiver", "EnergyShieldContraption")
            .map_err(|error| error.to_string())?;
        let commander_energy_shield = api
            .class("GRCore.dll", "GameRiver", "CS_EnergyShield")
            .map_err(|error| error.to_string())?;
        let fight_energy_shield = api
            .class("GRFight.dll", "GameRiver.Fight", "FightEnergyShield")
            .map_err(|error| error.to_string())?;
        let owner_advanced_shield = api
            .class(
                "GRFight.dll",
                "GameRiver.Fight",
                "AdvancedEnergyShieldController",
            )
            .map_err(|error| error.to_string())?;
        let spawned_temporary_shield = api
            .class(
                "GRFight.dll",
                "GameRiver.Fight",
                "SpawnAdvancedShieldController",
            )
            .map_err(|error| error.to_string())?;
        let fight_team = api
            .class("GRFight.dll", "GameRiver.Fight", "FightTeam")
            .map_err(|error| error.to_string())?;
        let fight_team_buildings = api
            .field(fight_team, "buildings")
            .map_err(|error| error.to_string())?;
        let fight_team_constructions = api
            .field(fight_team, "constructions")
            .map_err(|error| error.to_string())?;
        let projectile_controllers = api
            .field(projectile_system, "projectileControllers")
            .map_err(|error| error.to_string())?;
        let projectile_in_energy_shields = api
            .class("GRFight.dll", "GameRiver.Fight", "ProjectileController")
            .and_then(|class| api.field(class, "inEnergyShields"))
            .map_err(|error| error.to_string())?;
        let projectile_move_range = api
            .class("GRFight.dll", "GameRiver.Fight", "FightProjectile")
            .and_then(|class| api.field(class, "moveRange"))
            .map_err(|error| error.to_string())?;
        let range_item_affected_units = api
            .field(range_item_controller, "affectedUnits")
            .map_err(|error| error.to_string())?;
        let range_item_affected_unit_times = api
            .field(range_item_controller, "affectedUnitTimes")
            .map_err(|error| error.to_string())?;
        let range_item_effect_time_duration = api
            .field(range_item_controller, "effectTimeDuration")
            .map_err(|error| error.to_string())?;
        let range_item_time = api
            .field(range_item, "time")
            .map_err(|error| error.to_string())?;
        let range_item_life_time = api
            .field(range_item, "lifeTime")
            .map_err(|error| error.to_string())?;
        let ground_fire_time = api
            .field(fight_ground_fire, "time")
            .map_err(|error| error.to_string())?;
        let ground_fire_life_time = api
            .field(fight_ground_fire, "lifeTime")
            .map_err(|error| error.to_string())?;
        let grid_position_x = api
            .field(grid_block, "positionX")
            .map_err(|error| error.to_string())?;
        let grid_position_y = api
            .field(grid_block, "positionY")
            .map_err(|error| error.to_string())?;
        let grid_rows = api
            .field(grid_block, "grids")
            .map_err(|error| error.to_string())?;
        let grid_size = api
            .field(grid_block, "<Size>k__BackingField")
            .map_err(|error| error.to_string())?;
        let motion_controller = api
            .class("GRFight.dll", "GameRiver.Fight", "MotionController")
            .map_err(|error| error.to_string())?;
        let motion_fsm = api
            .field(motion_controller, "fsm")
            .map_err(|error| error.to_string())?;
        let motion_idle_state = api
            .class("GRFight.dll", "GameRiver.Fight", "MotionIdleState")
            .map_err(|error| error.to_string())?;
        let motion_move_state = api
            .class("GRFight.dll", "GameRiver.Fight", "MotionMoveState")
            .map_err(|error| error.to_string())?;
        let motion_attack_state = api
            .class("GRFight.dll", "GameRiver.Fight", "MotionAttackState")
            .map_err(|error| error.to_string())?;
        let motion_stop_state = api
            .class("GRFight.dll", "GameRiver.Fight", "MotionStopState")
            .map_err(|error| error.to_string())?;
        let motion_transition_state = api
            .class("GRFight.dll", "GameRiver.Fight", "TransitionState")
            .map_err(|error| error.to_string())?;
        let fight_mech_lock_target = api
            .class("GRFight.dll", "GameRiver.Fight", "FightMech")
            .and_then(|class| api.field(class, "lockTarget"))
            .map_err(|error| error.to_string())? as usize;
        let fight_mech_body = api
            .class("GRFight.dll", "GameRiver.Fight", "FightMech")
            .and_then(|class| api.field(class, "mechBody"))
            .map_err(|error| error.to_string())? as usize;
        let fight_skill = api
            .class("GRFight.dll", "GameRiver.Fight", "FightSkill")
            .ok();
        let fight_skill_lock_target = fight_skill
            .and_then(|class| api.field(class, "lockTarget").ok())
            .map(|field| field as usize);
        let fight_skill_attack_target = fight_skill
            .and_then(|class| api.field(class, "attackTarget").ok())
            .map(|field| field as usize);
        let skill_state_fields = (|| {
            let skill = fight_skill?;
            let skill_base = api
                .class("GRFight.dll", "GameRiver.Fight", "FightSkillBase")
                .ok()?;
            let controller = api
                .class("GRFight.dll", "GameRiver.Fight", "SkillStateController")
                .ok()?;
            let attack = api
                .class("GRFight.dll", "GameRiver.Fight", "SkillAttackController")
                .ok()?;
            let field = |class, name| api.field(class, name).ok().map(|field| field as usize);
            Some(SkillStateFields {
                state_controller: field(skill, "stateController")?,
                state_fsm: field(controller, "fsm")?,
                fsm_current: field(
                    api.class("GRFight.dll", "GameRiver.Fight", "SimpleFSM")
                        .ok()?,
                    "currentState",
                )?,
                attack_controller: field(skill, "attackController")?,
                current: field(attack, "currentController")?,
                before: field(attack, "attackWaitBeforeController")?,
                attacking: field(attack, "attackingController")?,
                after: field(attack, "attackWaitAfterController")?,
                is_idle: field(skill_base, "<IsIdle>k__BackingField")?,
                attack_time: field(skill, "attackTime")?,
                attack_interval: field(skill, "attackInterval")?,
                perform_count: field(attack, "performCount")?,
            })
        })();
        let damage_performer = api
            .class("GRFight.dll", "GameRiver.Fight", "DamagePerformer")
            .map_err(|error| error.to_string())?;
        let fight_actor = api
            .class("GRFight.dll", "GameRiver.Fight", "FightActor")
            .map_err(|error| error.to_string())?;
        let projectile_add = api
            .method(projectile_system, "AddProjectile", 1)
            .map_err(|error| error.to_string())?;
        let projectile_create = api
            .method(projectile_system, "Create", 5)
            .map_err(|error| error.to_string())?;
        let projectile_destroy = api
            .method(projectile_system, "Destroy", 2)
            .map_err(|error| error.to_string())?;
        let damage_perform = api
            .method(damage_performer, "Perform", 3)
            .map_err(|error| error.to_string())?;
        let fight_actor_reduce_life = api
            .method(fight_actor, "ReduceLife", 1)
            .map_err(|error| error.to_string())?;
        let fight_controller_on_actor_hitted = api
            .method(fight, "OnActorHitted", 2)
            .map_err(|error| error.to_string())?;
        let advanced_shield_damage = api
            .method(damage_performer, "PerformHitAdvancedEndergyShieldEffect", 4)
            .map_err(|error| error.to_string())?;
        let fight_mech_on_dead = api
            .class("GRFight.dll", "GameRiver.Fight", "FightMech")
            .and_then(|class| api.method(class, "OnDead", 0))
            .map_err(|error| error.to_string())?;
        let fight_crystal_on_dead = api
            .class("GRFight.dll", "GameRiver.Fight", "FightCrystal")
            .and_then(|class| api.method(class, "OnDead", 0))
            .map_err(|error| error.to_string())?;
        install_projectile_create_hook(api, projectile_create)?;
        install_projectile_add_hook(api, projectile_add)?;
        install_projectile_destroy_hook(api, projectile_destroy)?;
        install_damage_perform_hook(api, damage_perform)?;
        causes::install(api)?;
        install_fight_actor_reduce_life_hook(api, fight_actor_reduce_life)?;
        install_fight_controller_on_actor_hitted_hook(api, fight_controller_on_actor_hitted)?;
        install_advanced_shield_damage_hook(api, advanced_shield_damage)?;
        install_fight_mech_on_dead_hook(api, fight_mech_on_dead)?;
        install_fight_crystal_on_dead_hook(api, fight_crystal_on_dead)?;
        let create_mech = api
            .method(fight, "CreateMech", 7)
            .map_err(|error| error.to_string())?;
        let fight_actor_add_life = api
            .method(fight_actor, "AddLife", 2)
            .map_err(|error| error.to_string())?;
        let fight_construction_add_life = api
            .class("GRFight.dll", "GameRiver.Fight", "FightConstruction")
            .and_then(|class| api.method(class, "AddLife", 2))
            .map_err(|error| error.to_string())?;
        let calculate_score = api
            .class("GRClient.dll", "GameRiver.Client", "FightResultController")
            .and_then(|class| api.method(class, "CalculateScore", 2))
            .map_err(|error| error.to_string())?;
        let calculate_result = api
            .class("GRClient.dll", "GameRiver.Client", "FightResultController")
            .and_then(|class| api.method(class, "CalculateResult", 1))
            .map_err(|error| error.to_string())?;
        install_inline_hook(
            api,
            calculate_result,
            calculate_result_hook as *const c_void,
            &ORIGINAL_CALCULATE_RESULT,
            "FightResultController.CalculateResult",
        )?;
        install_inline_hook(
            api,
            calculate_score,
            calculate_score_hook as *const c_void,
            &ORIGINAL_CALCULATE_SCORE,
            "FightResultController.CalculateScore",
        )?;
        install_inline_hook(
            api,
            create_mech,
            create_mech_hook as *const c_void,
            &ORIGINAL_FIGHT_CONTROLLER_CREATE_MECH,
            "FightController.CreateMech",
        )?;
        install_inline_hook(
            api,
            fight_actor_add_life,
            fight_actor_add_life_hook as *const c_void,
            &ORIGINAL_FIGHT_ACTOR_ADD_LIFE,
            "FightActor.AddLife",
        )?;
        install_inline_hook(
            api,
            fight_construction_add_life,
            fight_construction_add_life_hook as *const c_void,
            &ORIGINAL_FIGHT_CONSTRUCTION_ADD_LIFE,
            "FightConstruction.AddLife",
        )?;
        let shield_manager_destroy = api
            .class(
                "GRFight.dll",
                "GameRiver.Fight",
                "GroupAdvancedEnergyShieldManager",
            )
            .and_then(|class| {
                api.class_method_with_parameter_types(
                    class,
                    "Destroy",
                    &["GameRiver.Fight.FightEnergyShield"],
                )
            })
            .map_err(|error| error.to_string())?;
        let shield_manager_create = api
            .class(
                "GRFight.dll",
                "GameRiver.Fight",
                "GroupAdvancedEnergyShieldManager",
            )
            .and_then(|class| {
                api.class_method_with_parameter_types(
                    class,
                    "Create",
                    &["GameRiver.Fight.FightEnergyShield"],
                )
            })
            .map_err(|error| error.to_string())?;
        let range_item_remove = api
            .class("GRFight.dll", "GameRiver.Fight", "RangeItem")
            .and_then(|class| api.method(class, "Remove", 0))
            .map_err(|error| error.to_string())?;
        let range_item_controller_exit_fight = api
            .class("GRFight.dll", "GameRiver.Fight", "RangeItemController")
            .and_then(|class| api.method(class, "OnExitFight", 0))
            .map_err(|error| error.to_string())?;
        install_buff_hooks(api)?;
        install_inline_hook(
            api,
            range_item_controller_exit_fight,
            range_item_controller_exit_fight_hook as *const c_void,
            &ORIGINAL_RANGE_ITEM_CONTROLLER_EXIT_FIGHT,
            "RangeItemController.OnExitFight",
        )?;
        install_inline_hook(
            api,
            shield_manager_destroy,
            shield_manager_destroy_hook as *const c_void,
            &ORIGINAL_SHIELD_MANAGER_DESTROY,
            "GroupAdvancedEnergyShieldManager.Destroy",
        )?;
        install_inline_hook(
            api,
            shield_manager_create,
            shield_manager_create_hook as *const c_void,
            &ORIGINAL_SHIELD_MANAGER_CREATE,
            "GroupAdvancedEnergyShieldManager.Create",
        )?;
        install_inline_hook(
            api,
            range_item_remove,
            range_item_remove_hook as *const c_void,
            &ORIGINAL_RANGE_ITEM_REMOVE,
            "RangeItem.Remove",
        )?;
        install_update_hook(api, update)?;
        install_match_update_hook(api, match_update)?;
        install_player_finish_deploy_hook(api, player_finish_deploy)?;
        install_inline_hook(
            api,
            enter_deployment_after,
            enter_deployment_after_hook as *const c_void,
            &ORIGINAL_ENTER_DEPLOYMENT_AFTER,
            "BattleSystem.OnEnterDeploymentAfter",
        )?;
        install_post_render_hook(api, post_render)?;
        let (selector, selector_error) = match selector::initialize(api) {
            Ok(selector) => (Some(selector), None),
            Err(error) => (None, Some(error)),
        };
        let (checker, checker_error) = match initialize_checker_instrumentation(api) {
            Ok(checker) => (Some(checker), None),
            Err(error) => (None, Some(error)),
        };
        let (rvo, rvo_error) = match rvo::initialize(api) {
            Ok(rvo) => (Some(rvo), None),
            Err(error) => (None, Some(error)),
        };
        let (reach, reach_error) = match reach::initialize(api) {
            Ok(reach) => (Some(reach), None),
            Err(error) => (None, Some(error)),
        };
        let control = control::initialize(api)?;
        let rebirth = rebirth::initialize(api)?;
        let (exp_range, exp_range_error) = match exp_range::initialize(api) {
            Ok(()) => (true, None),
            Err(error) => (false, Some(error)),
        };
        Ok(Metadata {
            projectile_system_class: projectile_system as usize,
            range_item_system_class: range_item_system as usize,
            fight_ground_fire_class: fight_ground_fire as usize,
            advanced_energy_shield_system_class: advanced_energy_shield_system as usize,
            energy_shield_contraption_class: energy_shield_contraption as usize,
            commander_energy_shield_class: commander_energy_shield as usize,
            fight_energy_shield_class: fight_energy_shield as usize,
            owner_advanced_shield_class: owner_advanced_shield as usize,
            spawned_temporary_shield_class: spawned_temporary_shield as usize,
            fight_team_buildings: fight_team_buildings as usize,
            fight_team_constructions: fight_team_constructions as usize,
            projectile_controllers: projectile_controllers as usize,
            projectile_in_energy_shields: projectile_in_energy_shields as usize,
            projectile_move_range: projectile_move_range as usize,
            range_item_affected_units: range_item_affected_units as usize,
            range_item_affected_unit_times: range_item_affected_unit_times as usize,
            range_item_effect_time_duration: range_item_effect_time_duration as usize,
            range_item_time: range_item_time as usize,
            range_item_life_time: range_item_life_time as usize,
            ground_fire_time: ground_fire_time as usize,
            ground_fire_life_time: ground_fire_life_time as usize,
            grid_position_x: grid_position_x as usize,
            grid_position_y: grid_position_y as usize,
            grid_rows: grid_rows as usize,
            grid_size: grid_size as usize,
            motion_fsm: motion_fsm as usize,
            motion_idle_state_class: motion_idle_state as usize,
            motion_move_state_class: motion_move_state as usize,
            motion_attack_state_class: motion_attack_state as usize,
            motion_stop_state_class: motion_stop_state as usize,
            motion_transition_state_class: motion_transition_state as usize,
            fight_mech_lock_target,
            fight_mech_body,
            fight_skill_class: fight_skill.map(|class| class as usize),
            fight_skill_lock_target,
            fight_skill_attack_target,
            skill_state_fields,
            selector,
            selector_error,
            statistics: Some(statistics::initialize(api)?),
            production: production::initialize(api)?,
            siege: siege::initialize(api)?,
            checker,
            checker_error,
            rvo,
            rvo_error,
            reach,
            reach_error,
            control,
            rebirth,
            exp_range,
            exp_range_error,
        })
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn initialize_checker_instrumentation(api: Api) -> Result<CheckerMetadata, String> {
    let checker = api
        .class("GRFight.dll", "GameRiver.Fight", "SkillAttackableChecker")
        .map_err(|error| error.to_string())?;
    let check = api
        .method(checker, "Check", 1)
        .map_err(|error| error.to_string())?;
    let owner_behaviour = api
        .class("GRFight.dll", "GameRiver.Fight", "SkillOwnerBehaviour")
        .map_err(|error| error.to_string())?;
    let checker_skill = api
        .field(checker, "skill")
        .map_err(|error| error.to_string())?;
    let skill_owner = api
        .field(owner_behaviour, "skillOwner")
        .map_err(|error| error.to_string())?;
    install_inline_hook(
        api,
        check,
        checker_check_hook as *const c_void,
        &ORIGINAL_CHECKER_CHECK,
        "SkillAttackableChecker.Check",
    )?;
    Ok(CheckerMetadata {
        checker_skill: checker_skill as usize,
        skill_owner: skill_owner as usize,
    })
}

pub(crate) fn start(
    runtime: &Runtime,
    mode: CaptureStartMode,
    visual: bool,
    speed_up: bool,
    instruments: Instruments,
) -> Result<(), String> {
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(error) = &state.availability {
        return Err(format!("native capture is unavailable: {error}"));
    }
    if state.armed {
        return Err("a fight recording is already active".into());
    }
    if (instruments.target_refs || instruments.skill_attackable_checker)
        && (state.metadata.fight_skill_class.is_none()
            || state.metadata.fight_skill_lock_target.is_none()
            || state.metadata.fight_skill_attack_target.is_none())
    {
        return Err(
            "target-reference instrumentation is unavailable because native target fields could not be resolved"
                .into(),
        );
    }
    if instruments.unit_pose {
        validate_pose_availability(runtime.api)?;
    }
    validate_target_availability(instruments, &state.metadata)?;
    validate_checker_availability(instruments, &state.metadata)?;
    validate_reach_availability(instruments, &state.metadata)?;
    validate_exp_range_availability(instruments, &state.metadata)?;
    if instruments.rvo.any() && state.metadata.rvo.is_none() {
        return Err(format!(
            "the RVO channels are unavailable: {}",
            state
                .metadata
                .rvo_error
                .as_deref()
                .unwrap_or("native RVO methods or hooks could not be resolved")
        ));
    }
    // A replay is armed from the main menu, before its match exists.
    if mode == CaptureStartMode::TrainingGround {
        require_deployment(runtime)?;
    }
    let current_match = runtime.current_match();
    if current_match.is_null() && mode == CaptureStartMode::TrainingGround {
        return Err("active match disappeared before recording started".into());
    }
    let layout = match mode {
        CaptureStartMode::TrainingGround => {
            let (_, context) = recording_context(runtime)?;
            Some(read_native_layout(
                runtime,
                &context,
                &state.metadata,
                None,
            )?)
        }
        CaptureStartMode::Replay(_) => None,
    };
    state.reset_session();
    state.deployment_layout = layout;
    if speed_up && !visual {
        state.restore_time_scale = Some(time_scale(runtime.api)?);
    }
    state.await_replay_deployment = mode != CaptureStartMode::TrainingGround;
    state.replay_round = match mode {
        CaptureStartMode::Replay(round) => Some(round),
        CaptureStartMode::TrainingGround => None,
    };
    state.instruments = instruments;
    if visual {
        state.visual = Some(VisualCapture::new(runtime)?);
    }
    state.armed = true;
    rvo::arm(instruments.rvo);
    reach::arm(instruments.projectile_reach);
    exp_range::arm(instruments.exp_range);
    selector::arm(instruments.target);
    let scaled = state.restore_time_scale.is_some();
    drop(state);
    // Scaled from arming, not from the first fighting tick: the transition
    // into fighting runs on scaled time too, and took two seconds unscaled.
    if scaled && let Err(error) = set_time_scale(runtime.api, RECORDING_TIME_SCALE) {
        abort(&error);
        if let Err(restore_error) = stop(runtime.api) {
            return Err(format!("{error}; cannot restore capture: {restore_error}"));
        }
        return Err(error);
    }

    if mode == CaptureStartMode::TrainingGround
        && let Err(error) = runtime
            .api
            .invoke_void(current_match, "ChangeProcessState", &mut [])
    {
        let message = format!("cannot start fight: {error}");
        abort(&message);
        if let Err(restore_error) = stop(runtime.api) {
            return Err(format!("{message}; cannot restore camera: {restore_error}"));
        }
        return Err(message);
    }
    Ok(())
}

fn require_deployment(runtime: &Runtime) -> Result<(), String> {
    let fight = runtime.current_fight();
    if fight.is_null() {
        return Err("fight controller is unavailable".into());
    }
    let deploying = runtime
        .api
        .invoke_value::<bool>(fight, "IsDeploying", &mut [])
        .map_err(|error| error.to_string())?;
    let fighting = runtime
        .api
        .invoke_value::<bool>(fight, "IsFighting", &mut [])
        .map_err(|error| error.to_string())?;
    if !deploying || fighting {
        return Err("recording requires deployment before fighting".into());
    }
    Ok(())
}

fn validate_target_availability(
    instruments: Instruments,
    metadata: &Metadata,
) -> Result<(), String> {
    if instruments.target.any() && metadata.selector.is_none() {
        Err(format!(
            "the target search channels are unavailable: {}",
            metadata
                .selector_error
                .as_deref()
                .unwrap_or("native selector methods or hooks could not be resolved")
        ))
    } else {
        Ok(())
    }
}

fn validate_exp_range_availability(
    instruments: Instruments,
    metadata: &Metadata,
) -> Result<(), String> {
    if instruments.exp_range && !metadata.exp_range {
        Err(format!(
            "{} is unavailable: {}",
            InstrumentChannel::ExpRange.as_str(),
            metadata
                .exp_range_error
                .as_deref()
                .unwrap_or("ExpSystem.AddRangeUnit could not be hooked")
        ))
    } else {
        Ok(())
    }
}

fn validate_reach_availability(
    instruments: Instruments,
    metadata: &Metadata,
) -> Result<(), String> {
    if instruments.projectile_reach && metadata.reach.is_none() {
        Err(format!(
            "{} is unavailable: {}",
            InstrumentChannel::ProjectileReach.as_str(),
            metadata
                .reach_error
                .as_deref()
                .unwrap_or("native reach methods or hooks could not be resolved")
        ))
    } else {
        Ok(())
    }
}

fn validate_checker_availability(
    instruments: Instruments,
    metadata: &Metadata,
) -> Result<(), String> {
    if instruments.skill_attackable_checker && metadata.checker.is_none() {
        Err(format!(
            "{} is unavailable: {}",
            InstrumentChannel::SkillAttackableChecker.as_str(),
            metadata
                .checker_error
                .as_deref()
                .unwrap_or("native checker method or hook could not be resolved")
        ))
    } else {
        Ok(())
    }
}

/// The match capture reads: the client's, or else the one the current fight
/// belongs to, which is how a headless `FastSimulationMatch` is reached.
fn capture_match(runtime: &Runtime) -> *mut Object {
    let current = runtime.current_match();
    if !current.is_null() {
        return current;
    }
    let fight = runtime.current_fight();
    if fight.is_null() {
        return ptr::null_mut();
    }
    let Ok(class) = runtime
        .api
        .class("GRFight.dll", "GameRiver.Fight", "FightController")
    else {
        return ptr::null_mut();
    };
    let Ok(field) = runtime.api.field(class, "match") else {
        return ptr::null_mut();
    };
    runtime
        .api
        .field_value::<*mut Object>(fight, field)
        .unwrap_or(ptr::null_mut())
}

/// Whether a replay's capture is still before the round it records: the
/// headless match fights every round up to it, and only that one is
/// recorded.
fn replay_round_pending(runtime: &Runtime, state: &CaptureState) -> Result<bool, String> {
    let Some(round) = state.replay_round else {
        return Ok(false);
    };
    if state.initialized {
        return Ok(false);
    }
    let current = capture_match(runtime);
    if current.is_null() {
        return Ok(true);
    }
    let current_round = runtime
        .api
        .invoke_value::<i32>(current, "get_RoundCount", &mut [])
        .map_err(|error| error.to_string())?;
    Ok(current_round != round)
}

fn time_scale(api: Api) -> Result<f32, String> {
    let time = api
        .class("UnityEngine.CoreModule.dll", "UnityEngine", "Time")
        .map_err(|error| error.to_string())?;
    api.invoke_static(time, "get_timeScale", &mut [])
        .and_then(|boxed| api.unbox::<f32>(boxed, "Time.get_timeScale"))
        .map_err(|error| format!("cannot read Time.timeScale: {error}"))
}

/// Sets Unity's `Time.timeScale`, which the game's own `TimeSystem` sets for
/// its speed-up.
fn set_time_scale(api: Api, scale: f32) -> Result<(), String> {
    let time = api
        .class("UnityEngine.CoreModule.dll", "UnityEngine", "Time")
        .map_err(|error| error.to_string())?;
    let mut scale = scale;
    api.invoke_static(time, "set_timeScale", &mut [argument(&mut scale)])
        .map(|_| ())
        .map_err(|error| format!("cannot set Time.timeScale: {error}"))
}

pub(crate) fn stop(api: Api) -> Result<(), String> {
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.armed = false;
    let restore_time_scale = state.restore_time_scale.take();
    state.pending_visual = None;
    state.traces.clear();
    let checker_error = reject_pending_checker_calls(&mut state, "explicit stop").err();
    let visual = state.visual.take();
    drop(state);
    if let Some(visual) = visual {
        visual.restore(true)?;
    }
    if let Some(scale) = restore_time_scale {
        set_time_scale(api, scale)?;
    }
    checker_error.map_or(Ok(()), Err)
}

fn reject_pending_checker_calls(state: &mut CaptureState, boundary: &str) -> Result<(), String> {
    if state.open_checker_calls.is_empty() && state.completed_checker_calls.is_empty() {
        return Ok(());
    }
    let error = format!(
        "checker probe {boundary} has {} open and {} undrained calls",
        state.open_checker_calls.len(),
        state.completed_checker_calls.len()
    );
    state.open_checker_calls.clear();
    state.completed_checker_calls.clear();
    Err(error)
}

pub(crate) fn poll() -> Option<CaptureMessage> {
    capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .queue
        .pop_front()
}

/// Called by the writer after both the terminal tick and settlement arrived.
/// Settlement may be emitted inside the final update, before its new objects
/// have been numbered, so the manifest cannot travel with settlement itself.
pub(crate) fn identities() -> Identities {
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    std::mem::take(&mut state.provenance.identities)
}

pub(crate) fn abort(reason: &str) {
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.fail(reason.to_owned());
}

type UpdateFn = unsafe extern "C" fn(*mut Object, *const MethodInfo);
type MatchUpdateFn = unsafe extern "C" fn(*mut Object, *const MethodInfo);
type PlayerFinishDeployFn = unsafe extern "C" fn(*mut Object, *const MethodInfo);
type PostRenderFn = unsafe extern "C" fn(*mut Object, *const MethodInfo);
type ProjectileCreateFn = unsafe extern "C" fn(
    *mut Object,
    *mut Object,
    FixedVec3,
    FixedVec3,
    i32,
    *mut Object,
    *const MethodInfo,
);
type ProjectileAddFn = unsafe extern "C" fn(*mut Object, *mut Object, *const MethodInfo);
type ProjectileDestroyFn = unsafe extern "C" fn(*mut Object, *mut Object, bool, *const MethodInfo);
type DamagePerformFn = unsafe extern "C" fn(
    *mut Object,
    *mut Object,
    *mut Object,
    *mut Object,
    *const MethodInfo,
) -> i32;
type FightActorReduceLifeFn =
    unsafe extern "C" fn(*mut Object, NativeHitDamageInfo, *const MethodInfo) -> i32;
type FightControllerOnActorHittedFn =
    unsafe extern "C" fn(*mut Object, NativeHitDamageInfo, i32, *const MethodInfo);
type AdvancedShieldDamageFn =
    unsafe extern "C" fn(*mut Object, *mut Object, i32, FixedVec3, bool, *const MethodInfo) -> i32;
type ActorOnDeadFn = unsafe extern "C" fn(*mut Object, *const MethodInfo);
type CreateMechFn = unsafe extern "C" fn(
    *mut Object,
    *mut Object,
    *mut Object,
    FixedVec3,
    FixedPoint,
    i32,
    *mut Object,
    bool,
    *const MethodInfo,
);
type AddLifeFn = unsafe extern "C" fn(*mut Object, i32, bool, *const MethodInfo);
type ShieldManagerDestroyFn = unsafe extern "C" fn(*mut Object, *mut Object, *const MethodInfo);
type RangeItemRemoveFn = unsafe extern "C" fn(*mut Object, *const MethodInfo);
type ObjectArgumentFn = unsafe extern "C" fn(*mut Object, *mut Object, *const MethodInfo);
type BuffResetFn = unsafe extern "C" fn(*mut Object, *mut Object, *mut Object, *const MethodInfo);
type CheckerCheckFn = unsafe extern "C" fn(*mut Object, bool, *const MethodInfo) -> bool;

/// `SkillAttackableChecker.Check(bool isAttackingCheck)`, forwarded unchanged.
///
/// While a checker capture is armed, the skill's lock, attack target, state
/// and attack phase are read on either side of the call — field reads only,
/// no managed call — and paired with what it returned.
unsafe extern "C" fn checker_check_hook(
    checker: *mut Object,
    is_attacking_check: bool,
    method: *const MethodInfo,
) -> bool {
    let original = ORIGINAL_CHECKER_CHECK.load(Ordering::Acquire);
    // SAFETY: the installer stores the trampoline for this exact IL2CPP method ABI.
    let original: CheckerCheckFn = unsafe { std::mem::transmute(original) };
    let opened = catch_unwind(AssertUnwindSafe(|| {
        open_native_checker_call(checker, is_attacking_check)
    }))
    .ok()
    .flatten();
    // SAFETY: all arguments are forwarded unchanged to the native method.
    let check_return = unsafe { original(checker, is_attacking_check, method) };
    if let Some((ordinal, skill)) = opened {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            complete_native_checker_call(ordinal, skill, check_return);
        }));
    }
    check_return
}

/// Reads a skill's lock, attack target, state and attack phase.
fn read_checker_skill_view(
    api: Api,
    metadata: &Metadata,
    skill: *mut Object,
) -> Result<RawCheckerSkillView, String> {
    let object = |field: Option<usize>, name: &str| {
        let field = field.ok_or_else(|| format!("FightSkill.{name} is unresolved"))?;
        api.field_value::<*mut Object>(skill, field as *mut FieldInfo)
            .map(|pointer| pointer as usize)
            .map_err(|error| error.to_string())
    };
    let (skill_state, skill_attack_phase, _) = match metadata.skill_state_fields {
        Some(fields) => read_skill_fsm_state(api, skill, fields)?,
        None => (None, None, None),
    };
    let integer = |owner: *mut Object, field: usize| {
        api.field_value::<i32>(owner, field as *mut FieldInfo)
            .map_err(|error| error.to_string())
    };
    let (attack_time, attack_interval, perform_count) = match metadata.skill_state_fields {
        Some(fields) => {
            let controller = api
                .field_value::<*mut Object>(skill, fields.attack_controller as *mut FieldInfo)
                .map_err(|error| error.to_string())?;
            (
                Some(integer(skill, fields.attack_time)?),
                Some(integer(skill, fields.attack_interval)?),
                if controller.is_null() {
                    None
                } else {
                    Some(integer(controller, fields.perform_count)?)
                },
            )
        }
        None => (None, None, None),
    };
    Ok(RawCheckerSkillView {
        lock_target: object(metadata.fight_skill_lock_target, "lockTarget")?,
        attack_target: object(metadata.fight_skill_attack_target, "attackTarget")?,
        skill_state,
        skill_attack_phase,
        attack_time,
        attack_interval,
        perform_count,
    })
}

fn open_native_checker_call(
    checker: *mut Object,
    is_attacking_check: bool,
) -> Option<(u64, usize)> {
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() {
        return None;
    }
    // SAFETY: runtime is boxed for the adapter process lifetime.
    let api = unsafe { &*runtime }.api;
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state.armed || !state.in_update || !state.instruments.skill_attackable_checker {
        return None;
    }
    let result = (|| {
        let fields = state
            .metadata
            .checker
            .ok_or("checker hook fired without its fields")?;
        let skill = api
            .field_value::<*mut Object>(checker, fields.checker_skill as *mut FieldInfo)
            .map_err(|error| error.to_string())?;
        if skill.is_null() {
            return Err("checker has no skill".to_owned());
        }
        let owner = api
            .field_value::<*mut Object>(skill, fields.skill_owner as *mut FieldInfo)
            .map_err(|error| error.to_string())?;
        let before = read_checker_skill_view(api, &state.metadata, skill)?;
        Ok((skill, owner, before))
    })();
    let (skill, owner, before) = match result {
        Ok(read) => read,
        Err(error) => {
            state.fail(format!("checker entry: {error}"));
            return None;
        }
    };
    let ordinal = state.next_checker_invocation_ordinal;
    state.next_checker_invocation_ordinal = ordinal.saturating_add(1);
    state.open_checker_calls.insert(
        ordinal,
        OpenCheckerCall {
            invocation_ordinal: ordinal,
            source_actor: owner as usize,
            skill: skill as usize,
            is_attacking_check,
            before,
        },
    );
    Some((ordinal, skill as usize))
}

fn complete_native_checker_call(ordinal: u64, skill: usize, check_return: bool) {
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() {
        return;
    }
    // SAFETY: runtime is boxed for the adapter process lifetime.
    let api = unsafe { &*runtime }.api;
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(entry) = state.open_checker_calls.remove(&ordinal) else {
        return;
    };
    match read_checker_skill_view(api, &state.metadata, skill as *mut Object) {
        Ok(after) => state.completed_checker_calls.push(CompletedCheckerCall {
            entry,
            after,
            check_return,
        }),
        Err(error) => state.fail(format!("checker return: {error}")),
    }
}

#[allow(clippy::too_many_lines)]
unsafe extern "C" fn update_hook(controller: *mut Object, method: *const MethodInfo) {
    let original = ORIGINAL_UPDATE.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: install_update_hook stores the trampoline for this exact method ABI.
    let original: UpdateFn = unsafe { std::mem::transmute(original) };
    let runtime = RUNTIME.load(Ordering::Acquire);
    let mut skip_update = false;
    {
        let mut state = capture_state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Keep the pending logic state on screen until the main camera renders it.
        // Pixel readback happens on the following update so screen-space UI is complete.
        if state.armed && state.visual.is_some() && state.pending_visual.is_some() {
            if state.render_completed {
                state.render_completed = false;
                if let Err(error) = flush_visual_frame(&mut state) {
                    state.fail(error);
                }
            } else {
                skip_update = true;
            }
        }
        if !skip_update {
            state.in_update = state.armed;
            state.traces.clear();
        }
    }
    if skip_update {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if runtime.is_null() {
            return;
        }
        // SAFETY: runtime is boxed for the adapter process lifetime.
        let runtime = unsafe { &*runtime };
        let mut state = capture_state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.armed || state.initialized {
            return;
        }
        match replay_round_pending(runtime, &state) {
            Ok(false) => {}
            Ok(true) => {
                state.in_update = false;
                return;
            }
            Err(error) => {
                state.in_update = false;
                state.fail(error);
                return;
            }
        }
        let result = (|| {
            if state.await_replay_deployment {
                let fight = runtime.current_fight();
                if fight.is_null() {
                    return Err("fight controller disappeared during replay deployment".into());
                }
                let fighting = runtime
                    .api
                    .invoke_value::<bool>(fight, "IsFighting", &mut [])
                    .map_err(|error| error.to_string())?;
                if fighting {
                    return Err(
                        "replay entered fighting before its completed deployment could be sampled"
                            .into(),
                    );
                }
                let current = capture_match(runtime);
                if current.is_null() {
                    return Err("active replay disappeared during deployment".into());
                }
                let player_manager = invoke_object(runtime.api, current, "GetPlayerManager")?;
                let prepared = runtime
                    .api
                    .invoke_value::<bool>(player_manager, "IsAllPlayerPrepareOver", &mut [])
                    .map_err(|error| error.to_string())?;
                if !prepared {
                    state.in_update = false;
                    return Ok(());
                }
                if state.deployment_layout.is_none() {
                    let (_, context) = recording_context(runtime)?;
                    state.deployment_layout = Some(read_native_layout(
                        runtime,
                        &context,
                        &state.metadata,
                        Some(opened(&state)?),
                    )?);
                }
                state.await_replay_deployment = false;
            }
            let initial = snapshot(runtime, &mut state, true)?;
            let (game_build, context) = recording_context(runtime)?;
            let layout = state
                .deployment_layout
                .take()
                .ok_or_else(|| "deployment layout disappeared before initial capture".to_owned())?;
            state.initialized = true;
            state.last_native_tick = Some(initial.native_tick);
            if let Some(visual) = state.visual.as_ref() {
                visual.apply_calibration()?;
            }
            provenance::bind(runtime, &mut state, &layout, &initial.world)?;
            state.push(CaptureMessage::Initial {
                game_build,
                context,
                layout,
            })?;
            Ok::<(), String>(())
        })();
        if let Err(error) = result {
            state.in_update = false;
            state.fail(error);
        }
    }));
    // SAFETY: controller and MethodInfo are forwarded unchanged from IL2CPP.
    unsafe { original(controller, method) };

    let _ = catch_unwind(AssertUnwindSafe(|| {
        if runtime.is_null() {
            return;
        }
        // SAFETY: runtime is boxed for the adapter process lifetime.
        let runtime = unsafe { &*runtime };
        let mut state = capture_state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.in_update = false;
        if !state.armed {
            return;
        }
        match replay_round_pending(runtime, &state) {
            Ok(false) => {}
            Ok(true) => {
                state.traces.clear();
                return;
            }
            Err(error) => {
                state.fail(error);
                return;
            }
        }
        let result = (|| {
            let fighting = runtime
                .api
                .invoke_value::<bool>(controller, "IsFighting", &mut [])
                .map_err(|error| error.to_string())?;
            if !state.initialized {
                if fighting && state.await_replay_deployment {
                    let (game_build, context) = recording_context(runtime)?;
                    let layout = read_native_layout(
                        runtime,
                        &context,
                        &state.metadata,
                        Some(opened(&state)?),
                    )?;
                    let initial = snapshot(runtime, &mut state, true)?;
                    if initial.native_tick != 0 {
                        return Err(format!(
                            "replay first became observable in fighting at native tick {}; pre-fight boundary was missed",
                            initial.native_tick
                        ));
                    }
                    state.await_replay_deployment = false;
                    state.initialized = true;
                    state.entered_fighting = true;
                    state.last_native_tick = Some(initial.native_tick);
                    provenance::bind(runtime, &mut state, &layout, &initial.world)?;
                    state.push(CaptureMessage::Initial {
                        game_build,
                        context,
                        layout,
                    })?;
                } else if fighting {
                    return Err(
                        "fight entered during FightController.Update before its pre-fight boundary could be sampled"
                            .into(),
                    );
                } else {
                    state.traces.clear();
                    return Ok(());
                }
            }
            // The game's `FightSpeedUpController` sets its own play speed
            // while it fights, so the scale is held on every update.
            if state.restore_time_scale.is_some() {
                set_time_scale(runtime.api, RECORDING_TIME_SCALE)?;
            }
            let next = snapshot(runtime, &mut state, false)?;
            let previous_native_tick = state
                .last_native_tick
                .ok_or_else(|| "capture lost its previous native tick".to_owned())?;
            if next.native_tick == previous_native_tick {
                if !state.traces.is_empty() {
                    return Err(
                        "combat events occurred without an advancing native logic tick".into(),
                    );
                }
                state.entered_fighting |= fighting;
                return Ok(());
            }
            if !state.entered_fighting && !fighting {
                if !state.traces.is_empty() {
                    return Err(
                        "combat events occurred before FightController entered fighting".into(),
                    );
                }
                state.last_native_tick = Some(next.native_tick);
                return Ok(());
            }
            if state.native_tick_step.is_none() && next.native_tick < previous_native_tick {
                if !state.traces.is_empty() {
                    return Err(
                        "combat events occurred while the native fight clock was resetting".into(),
                    );
                }
                state.entered_fighting = true;
                state.last_native_tick = Some(next.native_tick);
                return Ok(());
            }
            let terminal = state.entered_fighting && !fighting;
            let native_tick_step = next.native_tick.checked_sub(previous_native_tick);
            if native_tick_step.is_none() && !terminal {
                return Err(format!(
                    "native logic tick moved backwards from {previous_native_tick} to {}",
                    next.native_tick
                ));
            }
            state.last_native_tick = Some(next.native_tick);
            state.entered_fighting |= fighting;
            if let Some(native_tick_step) = native_tick_step {
                match state.native_tick_step {
                    None => state.native_tick_step = Some(native_tick_step),
                    Some(expected) if native_tick_step == expected => {}
                    Some(expected) => {
                        return Err(format!(
                            "native logic tick step changed from {expected} to {native_tick_step}"
                        ));
                    }
                }
                if native_tick_step == 0 {
                    return Err(format!(
                        "native logic tick did not advance from {previous_native_tick}"
                    ));
                }
            }
            if !state.shield_ids_finalized {
                return Err("combat snapshot preceded final shield identity assignment".into());
            }
            let traces = std::mem::take(&mut state.traces);
            let events = transition_events(&traces, &state)?;
            provenance::sampled_units(&mut state, &next.world.live_units)?;
            state.provenance.tick += 1;
            if let Some(shield) = next
                .world
                .shields
                .iter()
                .find(|s| s.controller.is_some_and(|c| c.recover_due_tick == Some(0)))
            {
                return Err(format!(
                    "shield recovery due at zero @ tick {} (native {}): {shield:?}",
                    state.provenance.tick, next.native_tick
                ));
            }
            if let Some(damage) = events.events.iter().find(|e| {
                matches!(e.payload, EventPayload::Damage { .. })
                    && (e.source.is_none() || e.source_team_id.is_none())
            }) {
                return Err(format!(
                    "damage attribution missing @ tick {}: {damage:?}",
                    state.provenance.tick
                ));
            }
            if let Some(visual) = state.visual.as_ref() {
                visual.apply_calibration()?;
                state.render_completed = false;
                state.pending_visual = Some(PendingVisualMessage::Transition {
                    events,
                    state: next.world,
                    instrument: next.instrument,
                    terminal,
                });
            } else {
                state.push(CaptureMessage::Transition {
                    events,
                    state: next.world,
                    instrument: next.instrument,
                    terminal,
                    frame: None,
                })?;
                if terminal {
                    state.armed = false;
                    if let Some(scale) = state.restore_time_scale.take() {
                        set_time_scale(runtime.api, scale)?;
                    }
                }
            }
            Ok::<(), String>(())
        })();
        if let Err(error) = result {
            state.fail(error);
        }
    }));
}

unsafe extern "C" fn match_update_hook(current: *mut Object, method: *const MethodInfo) {
    let original = ORIGINAL_MATCH_UPDATE.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: install_match_update_hook stores the trampoline for this exact method ABI.
    let original: MatchUpdateFn = unsafe { std::mem::transmute(original) };
    // SAFETY: current and MethodInfo are forwarded unchanged from IL2CPP.
    unsafe { original(current, method) };

    let _ = catch_unwind(AssertUnwindSafe(|| {
        let mut state = capture_state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.armed
            || state.visual.is_none()
            || !pending_visual_is_terminal(&state)
            || !state.render_completed
        {
            return;
        }
        state.render_completed = false;
        if let Err(error) = flush_visual_frame(&mut state) {
            state.fail(error);
        }
    }));
}

/// Reads each side's unit allocator once the replayed round has entered its
/// deployment: `BattleSystem.OnEnterDeploymentAfter` has run every module's,
/// the officers' squads among them, and no side's decision has replayed.
unsafe extern "C" fn enter_deployment_after_hook(system: *mut Object, method: *const MethodInfo) {
    let original = ORIGINAL_ENTER_DEPLOYMENT_AFTER.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: the installer stores the trampoline for this exact no-argument void ABI, and
    // system and MethodInfo are forwarded unchanged from IL2CPP exactly once.
    let original: PlayerFinishDeployFn = unsafe { std::mem::transmute(original) };
    unsafe { original(system, method) };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let runtime = RUNTIME.load(Ordering::Acquire);
        if runtime.is_null() {
            return;
        }
        // SAFETY: runtime is boxed for the adapter process lifetime.
        let runtime = unsafe { &*runtime };
        let mut state = capture_state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.armed || !state.await_replay_deployment {
            return;
        }
        match replay_round_pending(runtime, &state) {
            Ok(false) => {}
            Ok(true) => return,
            Err(error) => {
                state.fail(error);
                return;
            }
        }
        match read_next_units(runtime) {
            Ok(next_units) => {
                state.opening_next_units = Some(next_units);
            }
            Err(error) => state.fail(error),
        }
    }));
}

/// Each side's allocator as the replayed round opened, which names its
/// legacy units.
fn opened(state: &CaptureState) -> Result<[i32; 2], String> {
    state.opening_next_units.ok_or_else(|| {
        "the replayed round's deployment opened unobserved, so its legacy units are unknown"
            .to_owned()
    })
}

/// Each side's unit allocator, `UnitManager.NextUnitIndex`, by team.
fn read_next_units(runtime: &Runtime) -> Result<[i32; 2], String> {
    let current = capture_match(runtime);
    if current.is_null() {
        return Err("active replay disappeared as its round opened".into());
    }
    let player_manager = invoke_object(runtime.api, current, "GetPlayerManager")?;
    let controllers = invoke_object(runtime.api, player_manager, "GetPlayerControllers")?;
    let mut next_units = [None; 2];
    for index in 0..list_count(runtime.api, controllers, 32)? {
        let player_controller = list_item(runtime.api, controllers, index)?;
        let team = invoke_value::<i32>(runtime.api, player_controller, "GetTeamIndex")?;
        let slot = usize::try_from(team)
            .ok()
            .and_then(|team| next_units.get_mut(team))
            .ok_or_else(|| format!("unsupported native team index {team}"))?;
        let unit_manager = invoke_object(runtime.api, player_controller, "GetUnitManager")?;
        *slot = Some(invoke_value::<i32>(
            runtime.api,
            unit_manager,
            "get_NextUnitIndex",
        )?);
    }
    match next_units {
        [Some(blue), Some(red)] => Ok([blue, red]),
        _ => Err("the replay's round opened without both sides".into()),
    }
}

unsafe extern "C" fn player_finish_deploy_hook(player: *mut Object, method: *const MethodInfo) {
    let original = ORIGINAL_PLAYER_FINISH_DEPLOY.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let runtime = RUNTIME.load(Ordering::Acquire);
        if runtime.is_null() {
            return;
        }
        // SAFETY: runtime is boxed for the adapter process lifetime.
        let runtime = unsafe { &*runtime };
        let mut state = capture_state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.armed || !state.await_replay_deployment {
            return;
        }
        match replay_round_pending(runtime, &state) {
            Ok(false) => {}
            Ok(true) => return,
            Err(error) => {
                state.fail(error);
                return;
            }
        }
        let result = capture_replay_initial_before_final_deploy(runtime, &mut state, player);
        if let Err(error) = result {
            state.fail(error);
        }
    }));
    // SAFETY: the installer stores the trampoline for this exact no-argument void ABI, and
    // player and MethodInfo are forwarded unchanged from IL2CPP exactly once.
    let original: PlayerFinishDeployFn = unsafe { std::mem::transmute(original) };
    unsafe { original(player, method) };
}

fn capture_replay_initial_before_final_deploy(
    runtime: &Runtime,
    state: &mut CaptureState,
    player: *mut Object,
) -> Result<(), String> {
    if !is_final_player_finish_deploy(runtime, player)? {
        return Ok(());
    }
    let (game_build, context) = recording_context(runtime)?;
    let layout = read_native_layout(runtime, &context, &state.metadata, Some(opened(state)?))?;
    state.traces.clear();
    let initial = snapshot(runtime, state, true)?;
    if initial.native_tick != 0 {
        return Err(format!(
            "final replay deployment reached native tick {}; pre-fight boundary was missed",
            initial.native_tick
        ));
    }
    state.await_replay_deployment = false;
    state.initialized = true;
    state.last_native_tick = Some(initial.native_tick);
    provenance::bind(runtime, state, &layout, &initial.world)?;
    state.push(CaptureMessage::Initial {
        game_build,
        context,
        layout,
    })
}

fn is_final_player_finish_deploy(runtime: &Runtime, player: *mut Object) -> Result<bool, String> {
    if player.is_null() {
        return Err("PlayerController.FinishDeploy received a null player".into());
    }
    let current = capture_match(runtime);
    if current.is_null() {
        return Err("active replay disappeared while finishing deployment".into());
    }
    let player_manager = invoke_object(runtime.api, current, "GetPlayerManager")?;
    let controllers = invoke_object(runtime.api, player_manager, "GetPlayerControllers")?;
    let count = list_count(runtime.api, controllers, 16)?;
    if count < 2 {
        return Err(format!(
            "replay deployment requires at least two player controllers, found {count}"
        ));
    }
    let mut found_player = false;
    for index in 0..count {
        let controller = list_item(runtime.api, controllers, index)?;
        if controller.is_null() {
            return Err(format!("player controller {index} is null"));
        }
        let deployed = runtime
            .api
            .invoke_value::<bool>(controller, "IsDeployOver", &mut [])
            .map_err(|error| error.to_string())?;
        if controller == player {
            found_player = true;
            if deployed {
                return Ok(false);
            }
        } else if !deployed {
            return Ok(false);
        }
    }
    if !found_player {
        return Err("FinishDeploy player is absent from PlayerManager".into());
    }
    Ok(true)
}

unsafe extern "C" fn post_render_hook(camera: *mut Object, method: *const MethodInfo) {
    let original = ORIGINAL_POST_RENDER.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: install_post_render_hook stores the trampoline for this exact method ABI.
    let original: PostRenderFn = unsafe { std::mem::transmute(original) };
    // SAFETY: camera and MethodInfo are forwarded unchanged from IL2CPP.
    unsafe { original(camera, method) };

    let _ = catch_unwind(AssertUnwindSafe(|| {
        let mut state = capture_state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.armed || state.pending_visual.is_none() {
            return;
        }
        let Some(visual) = state.visual.as_ref() else {
            return;
        };
        match visual.api.gc_handle_target(visual.camera_handle) {
            Ok(capture_camera) if capture_camera == camera => state.render_completed = true,
            Ok(_) => {}
            Err(error) => state.fail(error.to_string()),
        }
    }));
}

fn pending_visual_is_terminal(state: &CaptureState) -> bool {
    matches!(
        state.pending_visual,
        Some(PendingVisualMessage::Transition { terminal: true, .. })
    )
}

fn flush_visual_frame(state: &mut CaptureState) -> Result<(), String> {
    let frame = state
        .visual
        .as_mut()
        .ok_or("visual capture disappeared before its pending logic frame")?
        .frame()?;
    let pending = state
        .pending_visual
        .take()
        .ok_or("visual capture has no pending logic frame")?;
    let terminal = matches!(
        pending,
        PendingVisualMessage::Transition { terminal: true, .. }
    );
    if terminal {
        state.armed = false;
        state
            .visual
            .take()
            .ok_or("visual capture disappeared before camera restoration")?
            .restore(true)?;
    }
    match pending {
        PendingVisualMessage::Transition {
            events,
            state: world,
            instrument,
            terminal,
        } => state.push(CaptureMessage::Transition {
            events,
            state: world,
            instrument,
            terminal,
            frame: Some(frame),
        }),
    }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn projectile_create_hook(
    system: *mut Object,
    fight_skill: *mut Object,
    target_position: FixedVec3,
    target_position_offset: FixedVec3,
    skill_index: i32,
    target: *mut Object,
    method: *const MethodInfo,
) {
    let original = ORIGINAL_PROJECTILE_CREATE.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: hook installer stored a trampoline with this method ABI.
    let original: ProjectileCreateFn = unsafe { std::mem::transmute(original) };
    ACTIVE_PROJECTILE_CHANNEL.with(|active| {
        let previous = active.replace(Some((fight_skill as usize, skill_index)));
        // SAFETY: IL2CPP arguments are forwarded unchanged.
        unsafe {
            original(
                system,
                fight_skill,
                target_position,
                target_position_offset,
                skill_index,
                target,
                method,
            );
        }
        active.set(previous);
    });
}

unsafe extern "C" fn projectile_add_hook(
    system: *mut Object,
    controller: *mut Object,
    method: *const MethodInfo,
) {
    let original = ORIGINAL_PROJECTILE_ADD.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: hook installer stored a trampoline with this method ABI.
    let original: ProjectileAddFn = unsafe { std::mem::transmute(original) };
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    unsafe { original(system, controller, method) };
    let _ = catch_unwind(AssertUnwindSafe(|| record_projectile_release(controller)));
}

unsafe extern "C" fn projectile_destroy_hook(
    system: *mut Object,
    controller: *mut Object,
    intercepted: bool,
    method: *const MethodInfo,
) {
    let original = ORIGINAL_PROJECTILE_DESTROY.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        record_projectile_removal(controller, intercepted);
    }));
    // SAFETY: hook installer stored a trampoline with this method ABI.
    let original: ProjectileDestroyFn = unsafe { std::mem::transmute(original) };
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    unsafe { original(system, controller, intercepted, method) };
}

unsafe extern "C" fn damage_perform_hook(
    performer: *mut Object,
    provider: *mut Object,
    target: *mut Object,
    advanced_shield: *mut Object,
    method: *const MethodInfo,
) -> i32 {
    let original = ORIGINAL_DAMAGE_PERFORM.load(Ordering::Acquire);
    if original.is_null() {
        return 0;
    }
    // SAFETY: hook installer stored a trampoline with this method ABI.
    let original: DamagePerformFn = unsafe { std::mem::transmute(original) };
    let context = resolve_damage_context(provider);
    let previous_context = ACTIVE_DAMAGE_CONTEXT.with(|active| active.replace(Some(context)));
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    let result = unsafe { original(performer, provider, target, advanced_shield, method) };
    ACTIVE_DAMAGE_CONTEXT.with(|active| active.set(previous_context));
    result
}

fn resolve_damage_context(provider: *mut Object) -> DamageContext {
    if provider.is_null() {
        return DamageContext {
            source: causes::effect(),
            ..DamageContext::default()
        };
    }
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() {
        return DamageContext::default();
    }
    // SAFETY: runtime is boxed for the adapter process lifetime.
    let runtime = unsafe { &*runtime };
    let (provider_reference, projectile_skill_slot) = {
        let state = capture_state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.armed || !state.in_update {
            return DamageContext::default();
        }
        let reference = object_ref_from_pointer(provider as usize, &state);
        let slot = reference
            .filter(|reference| reference.kind == ObjectKind::Projectile)
            .and_then(|reference| state.projectile_skill_slots.get(&reference.id).copied());
        (reference, slot)
    };
    let owner = runtime
        .api
        .invoke(
            provider,
            "GameRiver.Fight.IDamageProvider.GetOwner",
            &mut [],
        )
        .or_else(|_| runtime.api.invoke(provider, "GetOwner", &mut []))
        .unwrap_or(ptr::null_mut());
    let owner_actor = if owner.is_null() {
        ptr::null_mut()
    } else {
        runtime
            .api
            .invoke(owner, "GetFightActor", &mut [])
            .unwrap_or(ptr::null_mut())
    };
    let team_controller = runtime
        .api
        .invoke(
            provider,
            "GameRiver.Fight.IDamageProvider.GetTeamController",
            &mut [],
        )
        .or_else(|_| runtime.api.invoke(provider, "GetTeamController", &mut []))
        .unwrap_or(ptr::null_mut());
    let native_team_id = if team_controller.is_null() {
        None
    } else {
        invoke_value::<i32>(runtime.api, team_controller, "GetTeamIndex")
            .ok()
            .and_then(|value| u32::try_from(value).ok())
    };
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let attributed = match causes::provider(runtime.api, &mut state, provider) {
        Ok(source) => source,
        Err(error) => {
            drop(state);
            abort(&error);
            return DamageContext::default();
        }
    };
    let source = object_ref_from_pointer(owner as usize, &state)
        .or_else(|| object_ref_from_pointer(owner_actor as usize, &state))
        .or(provider_reference);
    let source_team_id =
        native_team_id.or_else(|| source.and_then(|value| state.object_teams.get(&value).copied()));
    drop(state);
    let skill_slot =
        match projectile_skill_slot.map_or_else(|| damage_skill_slot(runtime.api, provider), Ok) {
            Ok(slot) => slot,
            Err(error) => {
                let mut state = capture_state()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if state.armed {
                    state.fail(format!("damage skill: {error}"));
                }
                None
            }
        };
    DamageContext {
        source: attributed
            .or_else(|| source.map(provenance::Cause::Known))
            .or_else(causes::effect),
        source_team_id,
        provider: provider_reference,
        skill_slot,
    }
}

/// Each damaging skill's last known slot, by pointer. Checked before use, so
/// an address a freed skill hands on cannot mislead it.
fn skill_slot_cache() -> &'static Mutex<BTreeMap<usize, u16>> {
    static CACHE: OnceLock<Mutex<BTreeMap<usize, u16>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// The index, in its owner's `GetSkills()`, of the skill a damage provider
/// deals for: a `SkillDamageProvider`'s or a `HitEffectControl`'s
/// `fightSkill`, or the skill a `FightProjectile` was fired from (its
/// `dataSource`, unless that is a land mine). Every other provider — a death
/// explosion, a kill explosion, a commander skill, an air drop — deals for no
/// skill. A skill its owner's list lacks, such as a child weapon skill,
/// answers for the parent it belongs to.
fn damage_skill_slot(api: Api, provider: *mut Object) -> Result<Option<u16>, String> {
    let class = |name: &str| {
        api.class("GRFight.dll", "GameRiver.Fight", name)
            .map_err(|error| error.to_string())
    };
    let field = |object: *mut Object, class: *mut Class, name: &str| {
        api.field(class, name)
            .and_then(|field| api.field_value::<*mut Object>(object, field))
            .map_err(|error| format!("{name}: {error}"))
    };
    let Some(provider_class) = api.object_class(provider) else {
        return Ok(None);
    };
    let fight_skill = class("FightSkill")?;
    let skill = if api.class_is_or_inherits(provider_class, class("FightProjectile")?) {
        field(provider, provider_class, "dataSource")?
    } else if api.class_is_or_inherits(provider_class, class("SkillDamageProvider")?)
        || api.class_is_or_inherits(provider_class, class("HitEffectControl")?)
    {
        field(provider, provider_class, "fightSkill")?
    } else {
        return Ok(None);
    };
    if skill.is_null()
        || !api
            .object_class(skill)
            .is_some_and(|skill_class| api.class_is_or_inherits(skill_class, fight_skill))
    {
        return Ok(None);
    }
    let owner = field(skill, fight_skill, "skillOwner")?;
    if owner.is_null() {
        return Err("a damaging skill has no owner".into());
    }
    skill_slot_in_owner(api, skill, owner)?
        .map(Some)
        .ok_or_else(|| {
            format!(
                "a {} deals for a skill its owner's GetSkills does not hold",
                api.object_class_name(provider)
            )
        })
}

/// The index of `skill` in `owner.GetSkills()`, or of the parent it belongs
/// to when the list does not hold it, as a child weapon skill's does not.
/// `None` when neither is listed.
fn skill_slot_in_owner(
    api: Api,
    skill: *mut Object,
    owner: *mut Object,
) -> Result<Option<u16>, String> {
    let fight_skill = api
        .class("GRFight.dll", "GameRiver.Fight", "FightSkill")
        .map_err(|error| error.to_string())?;
    let skills = invoke_object(api, owner, "GetSkills")?;
    let count = list_count(api, skills, i32::from(u16::MAX))?;
    // A skill keeps its slot, so the last answer is checked with one read
    // rather than found again by a walk over every skill.
    let cached = skill_slot_cache()
        .lock()
        .ok()
        .and_then(|cache| cache.get(&(skill as usize)).copied());
    if let Some(slot) = cached
        && i32::from(slot) < count
        && list_item(api, skills, i32::from(slot))? == skill
    {
        return Ok(Some(slot));
    }
    let mut wanted = skill;
    for _ in 0..2 {
        for slot in 0..count {
            if list_item(api, skills, slot)? == wanted {
                let slot = u16::try_from(slot).map_err(|_| "skill slot overflow".to_owned())?;
                if wanted == skill
                    && let Ok(mut cache) = skill_slot_cache().lock()
                {
                    cache.insert(skill as usize, slot);
                }
                return Ok(Some(slot));
            }
        }
        wanted = api
            .field(fight_skill, "<ParentSkill>k__BackingField")
            .and_then(|field| api.field_value::<*mut Object>(wanted, field))
            .map_err(|error| format!("<ParentSkill>k__BackingField: {error}"))?;
        if wanted.is_null() {
            break;
        }
    }
    Ok(None)
}

fn resolve_hit_damage_context(hit: NativeHitDamageInfo) -> DamageContext {
    let provider_context = resolve_damage_context(hit.damage_provider);
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() {
        return provider_context;
    }
    // SAFETY: runtime is boxed for the adapter process lifetime.
    let runtime = unsafe { &*runtime };
    let source_actor = if hit.source_skill_owner.is_null() {
        ptr::null_mut()
    } else {
        runtime
            .api
            .invoke(hit.source_skill_owner, "GetFightActor", &mut [])
            .unwrap_or(ptr::null_mut())
    };
    let native_team_id = if hit.source_team.is_null() {
        None
    } else {
        invoke_value::<i32>(runtime.api, hit.source_team, "GetTeamIndex")
            .ok()
            .and_then(|value| u32::try_from(value).ok())
    };
    let state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let source = object_ref_from_pointer(hit.source_skill_owner as usize, &state)
        .or_else(|| object_ref_from_pointer(source_actor as usize, &state));
    DamageContext {
        source: provider_context
            .source
            .or_else(|| source.map(provenance::Cause::Known))
            .or_else(|| {
                ACTIVE_DAMAGE_CONTEXT
                    .get()
                    .and_then(|context| context.source)
            }),
        source_team_id: native_team_id
            .or(provider_context.source_team_id)
            .or_else(|| source.and_then(|value| state.object_teams.get(&value).copied())),
        provider: provider_context.provider,
        skill_slot: provider_context.skill_slot,
    }
}

unsafe extern "C" fn fight_actor_reduce_life_hook(
    actor: *mut Object,
    hit: NativeHitDamageInfo,
    method: *const MethodInfo,
) -> i32 {
    let original = ORIGINAL_FIGHT_ACTOR_REDUCE_LIFE.load(Ordering::Acquire);
    if original.is_null() {
        return 0;
    }
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: FightActorReduceLifeFn = unsafe { std::mem::transmute(original) };
    let context = resolve_hit_damage_context(hit);
    let previous_context = ACTIVE_DAMAGE_CONTEXT.with(|active| active.replace(Some(context)));
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    let result = unsafe { original(actor, hit, method) };
    ACTIVE_DAMAGE_CONTEXT.with(|active| active.set(previous_context));
    result
}

unsafe extern "C" fn fight_controller_on_actor_hitted_hook(
    controller: *mut Object,
    hit: NativeHitDamageInfo,
    damage_taken: i32,
    method: *const MethodInfo,
) {
    let original = ORIGINAL_FIGHT_CONTROLLER_ON_ACTOR_HITTED.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: FightControllerOnActorHittedFn = unsafe { std::mem::transmute(original) };
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    unsafe { original(controller, hit, damage_taken, method) };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        record_damage(
            resolve_hit_damage_context(hit),
            hit.target_actor,
            ptr::null_mut(),
            hit.damage_real,
        );
    }));
}

unsafe extern "C" fn advanced_shield_damage_hook(
    performer: *mut Object,
    shield: *mut Object,
    damage: i32,
    position: FixedVec3,
    is_main_target: bool,
    method: *const MethodInfo,
) -> i32 {
    let original = ORIGINAL_ADVANCED_SHIELD_DAMAGE.load(Ordering::Acquire);
    if original.is_null() {
        return 0;
    }
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: AdvancedShieldDamageFn = unsafe { std::mem::transmute(original) };
    let context = ACTIVE_DAMAGE_CONTEXT
        .with(Cell::get)
        .unwrap_or_else(|| causes::performer(performer));
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    let result = unsafe { original(performer, shield, damage, position, is_main_target, method) };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        record_damage(context, ptr::null_mut(), shield, result);
    }));
    result
}

unsafe extern "C" fn fight_mech_on_dead_hook(actor: *mut Object, method: *const MethodInfo) {
    let original = ORIGINAL_FIGHT_MECH_ON_DEAD.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        record_actor_death(actor, ObjectKind::Unit);
    }));
    // SAFETY: hook installer stored the trampoline for FightMech.OnDead.
    let original: ActorOnDeadFn = unsafe { std::mem::transmute(original) };
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    unsafe { original(actor, method) };
}

unsafe extern "C" fn fight_crystal_on_dead_hook(actor: *mut Object, method: *const MethodInfo) {
    let original = ORIGINAL_FIGHT_CRYSTAL_ON_DEAD.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        record_actor_death(actor, ObjectKind::Building);
    }));
    // SAFETY: hook installer stored the trampoline for FightCrystal.OnDead.
    let original: ActorOnDeadFn = unsafe { std::mem::transmute(original) };
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    unsafe { original(actor, method) };
}

/// `FightController.CreateMech(team, mech, position, rotation, createType,
/// mechTeam, isRebirth)`, the funnel every unit joining a fight passes:
/// deployment, summons, spawns on death, production and air drops. A unit
/// that rises from its death passes it again with `isRebirth` set, and
/// deployment passes it outside the logic tick; neither joins the fight.
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn create_mech_hook(
    controller: *mut Object,
    team_controller: *mut Object,
    mech: *mut Object,
    position: FixedVec3,
    rotation: FixedPoint,
    create_type: i32,
    mech_team: *mut Object,
    is_rebirth: bool,
    method: *const MethodInfo,
) {
    let original = ORIGINAL_FIGHT_CONTROLLER_CREATE_MECH.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: CreateMechFn = unsafe { std::mem::transmute(original) };
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    unsafe {
        original(
            controller,
            team_controller,
            mech,
            position,
            rotation,
            create_type,
            mech_team,
            is_rebirth,
            method,
        );
    };
    if is_rebirth {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        record_unit_created(team_controller, mech);
    }));
}

type CalculateScoreFn =
    unsafe extern "C" fn(*mut Object, *mut Object, bool, *const MethodInfo) -> i32;

/// Records each standing score after native exit and experience pruning,
/// inside a natural final update or outside updates at forced timeout.
unsafe extern "C" fn calculate_score_hook(
    controller: *mut Object,
    team: *mut Object,
    is_alive: bool,
    method: *const MethodInfo,
) -> i32 {
    let original = ORIGINAL_CALCULATE_SCORE.load(Ordering::Acquire);
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: CalculateScoreFn = unsafe { std::mem::transmute(original) };
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    let score = unsafe { original(controller, team, is_alive, method) };
    if is_alive {
        let _ = catch_unwind(AssertUnwindSafe(|| record_team_score(team, score)));
    }
    score
}

fn record_team_score(team: *mut Object, score: i32) {
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() {
        return;
    }
    // SAFETY: runtime is boxed for the adapter process lifetime.
    let runtime = unsafe { &*runtime };
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state.armed || !state.initialized {
        return;
    }
    let result = (|| {
        let team_id = invoke_value::<i32>(runtime.api, team, "GetTeamIndex")?;
        let seat = usize::try_from(team_id).map_err(|_| "negative team index")?;
        let entry = state
            .settlement_scores
            .get_mut(seat)
            .ok_or("settlement scores an unknown team")?;
        if entry.replace(score).is_some() {
            return Err("settlement scores a team twice".into());
        }
        Ok::<(), String>(())
    })();
    if let Err(error) = result {
        state.fail(format!("fight settlement: {error}"));
    }
}

type CalculateResultFn = unsafe extern "C" fn(*mut Object, *mut Object, *const MethodInfo);

unsafe extern "C" fn calculate_result_hook(
    controller: *mut Object,
    snapshots: *mut Object,
    method: *const MethodInfo,
) {
    let original = ORIGINAL_CALCULATE_RESULT.load(Ordering::Acquire);
    // SAFETY: installer saved the trampoline for this exact native ABI.
    let original: CalculateResultFn = unsafe { std::mem::transmute(original) };
    // SAFETY: forward all native arguments unchanged, then read the completed reports.
    unsafe { original(controller, snapshots, method) };
    let _ = catch_unwind(AssertUnwindSafe(|| record_settlement(controller)));
}

/// Reads the native result, after both scores and contraption reports are complete.
fn record_settlement(controller: *mut Object) {
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() {
        return;
    }
    // SAFETY: runtime is boxed for the adapter process lifetime.
    let runtime = unsafe { &*runtime };
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state.armed || !state.initialized {
        return;
    }
    let result = (|| {
        let [Some(blue), Some(red)] = state.settlement_scores else {
            return Err("fight result has not scored both teams".into());
        };
        let result = invoke_object(runtime.api, controller, "GetFightResult")?;
        {
            let formations = statistics::read_formations(
                runtime.api,
                state
                    .metadata
                    .statistics
                    .as_ref()
                    .ok_or("statistics metadata is unavailable")?,
                &state,
            )?;
            let settlement = mechcore_mcfr::Settlement {
                formations,
                teams: vec![
                    mechcore_mcfr::TeamSettlement {
                        retained_contraptions: read_retained_contraptions(runtime.api, result, 0)?,
                        score: blue,
                        team_id: 0,
                    },
                    mechcore_mcfr::TeamSettlement {
                        retained_contraptions: read_retained_contraptions(runtime.api, result, 1)?,
                        score: red,
                        team_id: 1,
                    },
                ],
            };
            settlement.validate().map_err(|error| error.to_string())?;
            state.push(CaptureMessage::Settlement(settlement))?;
        }
        Ok::<(), String>(())
    })();
    if let Err(error) = result {
        state.fail(format!("fight settlement: {error}"));
    }
}

fn read_retained_contraptions(
    api: Api,
    result: *mut Object,
    mut team: i32,
) -> Result<Vec<i32>, String> {
    let report = api
        .invoke(result, "GetFightReport", &mut [argument(&mut team)])
        .map_err(|error| error.to_string())?;
    let class = api
        .object_class(report)
        .ok_or("fight report has no runtime class")?;
    let field = api
        .field(class, "Contraptions")
        .map_err(|error| error.to_string())?;
    let records: *mut Object = api
        .field_value(report, field)
        .map_err(|error| error.to_string())?;
    let mut indices = Vec::new();
    for position in 0..list_count(api, records, 10_000)? {
        let record = list_item(api, records, position)?;
        let class = api
            .object_class(record)
            .ok_or("contraption result has no runtime class")?;
        let field = api
            .field(class, "index")
            .map_err(|error| error.to_string())?;
        indices.push(
            api.field_value::<i32>(record, field)
                .map_err(|error| error.to_string())?,
        );
    }
    indices.sort_unstable();
    Ok(indices)
}

fn record_unit_created(team_controller: *mut Object, mech: *mut Object) {
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() {
        return;
    }
    // SAFETY: runtime is boxed for the adapter process lifetime.
    let runtime = unsafe { &*runtime };
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state.armed || !state.in_update || !state.initialized {
        return;
    }
    let result = (|| {
        let api = runtime.api;
        let team_index = invoke_value::<i32>(api, team_controller, "GetTeamIndex")?;
        let unit_type = invoke_value::<i32>(api, mech, "GetMechID")?;
        let transform = invoke_object(api, mech, "GetFightTransform")?;
        let position = vec3(invoke_value::<FixedVec3>(
            api,
            transform,
            "GetPositionInt3D",
        )?);
        let origin = causes::birth()?;
        state.provenance.births.insert(mech as usize, origin);
        if matches!(origin, provenance::Birth::Summon(_)) {
            state
                .provenance
                .summoned_life
                .insert(mech as usize, invoke_value(api, mech, "GetMaxLife")?);
        }
        state.original_unit_teams.insert(
            mech as usize,
            u32::try_from(team_index).map_err(|_| "invalid birth team")?,
        );
        state.traces.push(NativeTrace::UnitCreated {
            unit: mech as usize,
            team_id: u32::try_from(team_index)
                .map_err(|_| format!("invalid native team index {team_index}"))?,
            unit_type_id: u32::try_from(unit_type)
                .map_err(|_| format!("invalid unit type {unit_type}"))?,
            level: provenance::level(api, mech)?,
            origin,
            position,
        });
        Ok::<(), String>(())
    })();
    if let Err(error) = result {
        state.fail(format!("FightController.CreateMech trace failed: {error}"));
    }
}

/// `FightActor.AddLife(value, isShowLifeBar)`, which units, towers and
/// crystals heal through. Every heal shows the life bar; the two that do not,
/// the refill of a unit rising from its death and the heal a super deployment
/// gives each second a unit travels, are not heals and are not recorded.
unsafe extern "C" fn fight_actor_add_life_hook(
    actor: *mut Object,
    value: i32,
    show_life_bar: bool,
    method: *const MethodInfo,
) {
    // SAFETY: the slot holds the trampoline for FightActor.AddLife.
    unsafe {
        forward_add_life(
            &ORIGINAL_FIGHT_ACTOR_ADD_LIFE,
            actor,
            value,
            show_life_bar,
            method,
        );
    }
}

/// `FightConstruction.AddLife`, which fills its gauge itself rather than
/// through `FightActor.AddLife`.
unsafe extern "C" fn fight_construction_add_life_hook(
    actor: *mut Object,
    value: i32,
    show_life_bar: bool,
    method: *const MethodInfo,
) {
    // SAFETY: the slot holds the trampoline for FightConstruction.AddLife.
    unsafe {
        forward_add_life(
            &ORIGINAL_FIGHT_CONSTRUCTION_ADD_LIFE,
            actor,
            value,
            show_life_bar,
            method,
        );
    }
}

/// Forwards an `AddLife` call, and records the life it actually added,
/// which the full gauge clamps and the call does not return.
unsafe fn forward_add_life(
    slot: &AtomicPtr<c_void>,
    actor: *mut Object,
    value: i32,
    show_life_bar: bool,
    method: *const MethodInfo,
) {
    let original = slot.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: AddLifeFn = unsafe { std::mem::transmute(original) };
    let before = if show_life_bar {
        catch_unwind(AssertUnwindSafe(|| life_while_recording(actor)))
            .ok()
            .flatten()
    } else {
        None
    };
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    unsafe { original(actor, value, show_life_bar, method) };
    let Some(before) = before else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        record_healing(actor, before);
    }));
}

/// The actor's life, when a capture is recording the logic tick.
fn life_while_recording(actor: *mut Object) -> Option<i32> {
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() {
        return None;
    }
    // SAFETY: runtime is boxed for the adapter process lifetime.
    let runtime = unsafe { &*runtime };
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state.armed || !state.in_update {
        return None;
    }
    match invoke_value::<i32>(runtime.api, actor, "GetLife") {
        Ok(life) => Some(life),
        Err(error) => {
            state.fail(format!("AddLife: reading the life before: {error}"));
            None
        }
    }
}

fn record_healing(actor: *mut Object, before: i32) {
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() {
        return;
    }
    // SAFETY: runtime is boxed for the adapter process lifetime.
    let runtime = unsafe { &*runtime };
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state.armed || !state.in_update || !state.initialized {
        return;
    }
    match invoke_value::<i32>(runtime.api, actor, "GetLife") {
        Ok(after) => {
            let amount = after.saturating_sub(before);
            if amount > 0 {
                state.traces.push(NativeTrace::Healing {
                    target: actor as usize,
                    amount,
                });
            }
        }
        Err(error) => state.fail(format!("AddLife: reading the life after: {error}")),
    }
}

/// `GroupAdvancedEnergyShieldManager.Create(FightEnergyShield)`: the shield
/// is initialized before entry, and the method adds it to the collection.
/// Remember its birth before the call's event dispatch can destroy it.
unsafe extern "C" fn shield_manager_create_hook(
    manager: *mut Object,
    shield: *mut Object,
    method: *const MethodInfo,
) {
    let original = ORIGINAL_SHIELD_MANAGER_CREATE.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let runtime = RUNTIME.load(Ordering::Acquire);
        if runtime.is_null() || shield.is_null() {
            return;
        }
        // SAFETY: runtime is boxed for the adapter process lifetime.
        let runtime = unsafe { &*runtime };
        let mut state = capture_state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.armed || !state.in_update {
            return;
        }
        let result = (|| {
            let api = runtime.api;
            let team = invoke_object(api, shield, "GetTeamController")?;
            let team = invoke_value::<i32>(api, team, "GetTeamIndex")?;
            let team_id =
                u32::try_from(team).map_err(|_| format!("invalid shield birth team {team}"))?;
            let data = invoke_object(api, shield, "get_EnergyShieldData")?;
            let source_kind = shield_source_kind(api, data, &state.metadata)?;
            provenance::witness_shield(api, &mut state, shield, data, source_kind)?;
            let transform = invoke_object(api, shield, "GetFightTransform")?;
            let position = vec3(invoke_value::<FixedVec3>(
                api,
                transform,
                "GetPositionInt3D",
            )?);
            let pointer = shield as usize;
            if state.retired_shield_pointers.contains(&pointer) {
                state.shield_ids.remove(&pointer);
            }
            state.shield_births.push(ShieldBirth {
                pointer,
                team_id,
                source_kind,
                position,
                destroyed_position: None,
            });
            Ok::<(), String>(())
        })();
        if let Err(error) = result {
            state.fail(format!("shield creation trace failed: {error}"));
        }
    }));
    // SAFETY: Create has the same two-object void ABI as Destroy; forward once.
    let original: ShieldManagerDestroyFn = unsafe { std::mem::transmute(original) };
    unsafe { original(manager, shield, method) };
}

/// `GroupAdvancedEnergyShieldManager.Destroy(FightEnergyShield)`, the one
/// method that takes a shield out of the build's full collection. Why is read
/// before it runs: a shield whose energy is spent was broken by damage, which
/// is the only path that empties it first; one with an owner went with that
/// owner; any other was removed by a skill or a player. A shield leaving as
/// the round ends is destroyed after the fight's last tick, outside any
/// recording.
unsafe extern "C" fn shield_manager_destroy_hook(
    manager: *mut Object,
    shield: *mut Object,
    method: *const MethodInfo,
) {
    let original = ORIGINAL_SHIELD_MANAGER_DESTROY.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        record_removal_reason(shield, |api, shield| {
            let class = api
                .object_class(shield)
                .ok_or("a destroyed shield has no class")?;
            let field = |name: &str| api.field(class, name).map_err(|error| error.to_string());
            let energy: i32 = api
                .field_value(shield, field("energy")?)
                .map_err(|error| error.to_string())?;
            let owner: *mut Object = api
                .field_value(shield, field("owner")?)
                .map_err(|error| error.to_string())?;
            let reason = if energy <= 0 {
                ShieldDestroyedReason::EnergyDepleted
            } else if owner.is_null() {
                ShieldDestroyedReason::Scripted
            } else {
                ShieldDestroyedReason::OwnerDestroyed
            };
            let transform = invoke_object(api, shield, "GetFightTransform")?;
            let position = vec3(invoke_value::<FixedVec3>(
                api,
                transform,
                "GetPositionInt3D",
            )?);
            Ok(RemovalReason::Shield(reason, position))
        });
    }));
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: ShieldManagerDestroyFn = unsafe { std::mem::transmute(original) };
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    unsafe { original(manager, shield, method) };
}

/// `RangeItem.Remove()`, which every path that takes a terrain away ends in.
/// Why is read before it runs: inside `RangeItemController.OnExitFight` its
/// rounds are over, a fire's included, whose controller ignores the round
/// count and ends it with the fight; otherwise its time is over
/// (`UpdateItemStatus`) or its grid cells are all cleared (`RemoveGrids`).
/// Oil burnt into fire and oil cleared by a skill are removed with neither,
/// and stay `unknown`.
unsafe extern "C" fn range_item_remove_hook(item: *mut Object, method: *const MethodInfo) {
    let original = ORIGINAL_RANGE_ITEM_REMOVE.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        record_removal_reason(item, |api, item| {
            let reason = if EXITING_FIGHT.with(Cell::get) {
                TerrainRemovedReason::RoundExpired
            } else if invoke_value::<bool>(api, item, "IsTimeOver")? {
                TerrainRemovedReason::TimeExpired
            } else if invoke_value::<bool>(api, item, "IsGridMode")?
                && invoke_value::<bool>(api, item, "IsDeactiveInGridMode")?
            {
                TerrainRemovedReason::GridDepleted
            } else {
                TerrainRemovedReason::Unknown
            };
            let position = vec3(invoke_value::<FixedVec3>(api, item, "GetPosition")?);
            Ok(RemovalReason::Terrain(reason, position))
        });
    }));
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: RangeItemRemoveFn = unsafe { std::mem::transmute(original) };
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    unsafe { original(item, method) };
}

unsafe extern "C" fn range_item_controller_exit_fight_hook(
    controller: *mut Object,
    method: *const MethodInfo,
) {
    let original = ORIGINAL_RANGE_ITEM_CONTROLLER_EXIT_FIGHT.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: RangeItemRemoveFn = unsafe { std::mem::transmute(original) };
    let previous = EXITING_FIGHT.with(|exiting| exiting.replace(true));
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    unsafe { original(controller, method) };
    EXITING_FIGHT.with(|exiting| exiting.set(previous));
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn install_buff_hooks(api: Api) -> Result<(), String> {
    let error = |error: crate::il2cpp::Error| error.to_string();
    let manager = api
        .class("GRFight.dll", "GameRiver.Fight", "BuffManager")
        .map_err(error)?;
    let buff = api
        .class("GRFight.dll", "GameRiver.Fight", "Buff")
        .map_err(error)?;
    let typed = |name: &str, parameter: &str| {
        api.class_method_with_parameter_types(manager, name, &[parameter])
            .map_err(error)
    };
    let hooks: [(*const MethodInfo, *const c_void, &AtomicPtr<c_void>, &str); 7] = [
        (
            typed("AddBuff", "GameRiver.Fight.Buff")?,
            buff_manager_add_hook as *const c_void,
            &ORIGINAL_BUFF_MANAGER_ADD,
            "BuffManager.AddBuff(Buff)",
        ),
        (
            api.method(buff, "Reset", 2).map_err(error)?,
            buff_reset_hook as *const c_void,
            &ORIGINAL_BUFF_RESET,
            "Buff.Reset",
        ),
        (
            typed("RemoveBuff", "GameRiver.Fight.Buff")?,
            buff_manager_remove_hook as *const c_void,
            &ORIGINAL_BUFF_MANAGER_REMOVE,
            "BuffManager.RemoveBuff(Buff)",
        ),
        (
            typed("RemoveBuff", "GameRiver.Fight.IBuffData")?,
            buff_manager_remove_data_hook as *const c_void,
            &ORIGINAL_BUFF_MANAGER_REMOVE_DATA,
            "BuffManager.RemoveBuff(IBuffData)",
        ),
        (
            api.method(manager, "RemoveBuffEffect", 1).map_err(error)?,
            buff_manager_remove_effect_hook as *const c_void,
            &ORIGINAL_BUFF_MANAGER_REMOVE_EFFECT,
            "BuffManager.RemoveBuffEffect",
        ),
        (
            api.method(manager, "ClearSelfResourceBuffByDisableTech", 1)
                .map_err(error)?,
            buff_manager_clear_disabled_hook as *const c_void,
            &ORIGINAL_BUFF_MANAGER_CLEAR_DISABLED,
            "BuffManager.ClearSelfResourceBuffByDisableTech",
        ),
        (
            api.method(manager, "Clear", 0).map_err(error)?,
            buff_manager_clear_hook as *const c_void,
            &ORIGINAL_BUFF_MANAGER_CLEAR,
            "BuffManager.Clear",
        ),
    ];
    for (method, replacement, slot, label) in hooks {
        install_inline_hook(api, method, replacement, slot, label)?;
    }
    Ok(())
}

/// `BuffManager.AddBuff(Buff)`, the private method every new buff joins its
/// actor's list through, once `Buff.Init` has filled it. A buff put on again
/// is not added a second time: see `buff_reset_hook`.
unsafe extern "C" fn buff_manager_add_hook(
    manager: *mut Object,
    buff: *mut Object,
    method: *const MethodInfo,
) {
    let original = ORIGINAL_BUFF_MANAGER_ADD.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: ObjectArgumentFn = unsafe { std::mem::transmute(original) };
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    unsafe { original(manager, buff, method) };
    let _ = catch_unwind(AssertUnwindSafe(|| record_buff_applied(buff, None)));
}

/// `Buff.Reset(newSource, data)`: the same buff put on an actor that already
/// has it, which restarts or extends its time instead of adding another.
unsafe extern "C" fn buff_reset_hook(
    buff: *mut Object,
    source: *mut Object,
    data: *mut Object,
    method: *const MethodInfo,
) {
    let original = ORIGINAL_BUFF_RESET.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: BuffResetFn = unsafe { std::mem::transmute(original) };
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    unsafe { original(buff, source, data, method) };
    let _ = catch_unwind(AssertUnwindSafe(|| record_buff_applied(buff, Some(source))));
}

/// `BuffManager.RemoveBuff(Buff)`, the private method every buff leaves
/// through, read before it runs and returns the buff to its pool. Why is the
/// caller: one of the scopes below, or else `BuffManager.Update` finding its
/// time run out.
unsafe extern "C" fn buff_manager_remove_hook(
    manager: *mut Object,
    buff: *mut Object,
    method: *const MethodInfo,
) {
    let original = ORIGINAL_BUFF_MANAGER_REMOVE.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| record_buff_removed(buff)));
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: ObjectArgumentFn = unsafe { std::mem::transmute(original) };
    // SAFETY: IL2CPP arguments are forwarded unchanged.
    unsafe { original(manager, buff, method) };
}

/// Runs `call` with `reason` as the scope any buff removed inside it leaves
/// under.
fn in_buff_removal_scope(reason: BuffRemovedReason, call: impl FnOnce()) {
    let previous = BUFF_REMOVAL_SCOPE.with(|scope| scope.replace(Some(reason)));
    call();
    BUFF_REMOVAL_SCOPE.with(|scope| scope.set(previous));
}

/// `BuffManager.RemoveBuff(IBuffData)`: a skill or technology taking a buff
/// off by its data.
unsafe extern "C" fn buff_manager_remove_data_hook(
    manager: *mut Object,
    data: *mut Object,
    method: *const MethodInfo,
) {
    let original = ORIGINAL_BUFF_MANAGER_REMOVE_DATA.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: ObjectArgumentFn = unsafe { std::mem::transmute(original) };
    in_buff_removal_scope(BuffRemovedReason::Removed, || {
        // SAFETY: IL2CPP arguments are forwarded unchanged.
        unsafe { original(manager, data, method) };
    });
}

/// `BuffManager.RemoveBuffEffect`, which `TeamTranslationSystem.ChangeTeam`
/// calls on an actor changing side.
unsafe extern "C" fn buff_manager_remove_effect_hook(
    manager: *mut Object,
    ignored: *mut Object,
    method: *const MethodInfo,
) {
    let original = ORIGINAL_BUFF_MANAGER_REMOVE_EFFECT.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: ObjectArgumentFn = unsafe { std::mem::transmute(original) };
    in_buff_removal_scope(BuffRemovedReason::TeamChanged, || {
        // SAFETY: IL2CPP arguments are forwarded unchanged.
        unsafe { original(manager, ignored, method) };
    });
    let _ = catch_unwind(AssertUnwindSafe(causes::team_changed));
}

/// `BuffManager.ClearSelfResourceBuffByDisableTech`, run when an actor's
/// technologies are disabled.
unsafe extern "C" fn buff_manager_clear_disabled_hook(
    manager: *mut Object,
    mech: *mut Object,
    method: *const MethodInfo,
) {
    let original = ORIGINAL_BUFF_MANAGER_CLEAR_DISABLED.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: ObjectArgumentFn = unsafe { std::mem::transmute(original) };
    in_buff_removal_scope(BuffRemovedReason::TechnologyDisabled, || {
        // SAFETY: IL2CPP arguments are forwarded unchanged.
        unsafe { original(manager, mech, method) };
    });
}

/// `BuffManager.Clear`, an actor's teardown.
unsafe extern "C" fn buff_manager_clear_hook(manager: *mut Object, method: *const MethodInfo) {
    let original = ORIGINAL_BUFF_MANAGER_CLEAR.load(Ordering::Acquire);
    if original.is_null() {
        return;
    }
    // SAFETY: hook installer stored the trampoline for this exact method ABI.
    let original: RangeItemRemoveFn = unsafe { std::mem::transmute(original) };
    in_buff_removal_scope(BuffRemovedReason::Cleared, || {
        // SAFETY: IL2CPP arguments are forwarded unchanged.
        unsafe { original(manager, method) };
    });
}

/// A buff's field, by name.
fn buff_field<T: Copy>(api: Api, buff: *mut Object, name: &str) -> Result<T, String> {
    let class = api.object_class(buff).ok_or("a buff has no class")?;
    let field = api.field(class, name).map_err(|error| error.to_string())?;
    api.field_value(buff, field)
        .map_err(|error| format!("Buff.{name}: {error}"))
}

/// Runs `read` under the capture lock while a capture records the logic
/// tick, and fails the capture, naming `label`, if it errs.
fn record_buff_trace(
    label: &str,
    read: impl FnOnce(Api, &mut CaptureState) -> Result<NativeTrace, String>,
) {
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() {
        return;
    }
    // SAFETY: runtime is boxed for the adapter process lifetime.
    let runtime = unsafe { &*runtime };
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state.armed || !state.in_update || !state.initialized {
        return;
    }
    match read(runtime.api, &mut state) {
        Ok(trace) => state.traces.push(trace),
        Err(error) => state.fail(format!("{label} trace failed: {error}")),
    }
}

fn record_buff_applied(buff: *mut Object, reset_source: Option<*mut Object>) {
    record_buff_trace("BuffManager.AddBuff", |api, state| {
        let buff_id = invoke_value::<i32>(api, buff, "GetBuffID")?;
        let team_controller: *mut Object = buff_field(api, buff, "sourceTeamController")?;
        let source_team_id = if team_controller.is_null() {
            None
        } else {
            let index = invoke_value::<i32>(api, team_controller, "GetTeamIndex")?;
            Some(u32::try_from(index).map_err(|_| format!("invalid team index {index}"))?)
        };
        let elapsed: i32 = buff_field(api, buff, "durationTime")?;
        let limit: i32 = buff_field(api, buff, "maxDurationtime")?;
        let applied_by = causes::effect();
        let source = match reset_source {
            Some(source) => source,
            None => buff_field::<*mut Object>(api, buff, "source")?,
        } as usize;
        state
            .provenance
            .buff_applied(buff as usize, reset_source.is_some(), source, applied_by);
        Ok(NativeTrace::BuffApplied {
            applied_by,
            target: buff_field::<*mut Object>(api, buff, "owner")? as usize,
            source,
            source_team_id,
            buff_id: u32::try_from(buff_id).map_err(|_| format!("invalid buff id {buff_id}"))?,
            duration: limit.saturating_sub(elapsed),
        })
    });
}

fn record_buff_removed(buff: *mut Object) {
    let scope = BUFF_REMOVAL_SCOPE.with(Cell::get);
    record_buff_trace("BuffManager.RemoveBuff", |api, state| {
        state.provenance.buff_effects.remove(&(buff as usize));
        let buff_id = invoke_value::<i32>(api, buff, "GetBuffID")?;
        let reason = match scope {
            Some(reason) => reason,
            None if invoke_value::<bool>(api, buff, "IsFinish")? => BuffRemovedReason::Expired,
            None => BuffRemovedReason::Unknown,
        };
        Ok(NativeTrace::BuffRemoved {
            target: buff_field::<*mut Object>(api, buff, "owner")? as usize,
            buff_id: u32::try_from(buff_id).map_err(|_| format!("invalid buff id {buff_id}"))?,
            reason,
        })
    });
}

enum RemovalReason {
    Shield(ShieldDestroyedReason, QVec3),
    Terrain(TerrainRemovedReason, QVec3),
}

/// Keeps why `object` is being removed, while a capture records the tick,
/// for the snapshot that finds it gone.
fn record_removal_reason(
    object: *mut Object,
    read: impl FnOnce(Api, *mut Object) -> Result<RemovalReason, String>,
) {
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() || object.is_null() {
        return;
    }
    // SAFETY: runtime is boxed for the adapter process lifetime.
    let runtime = unsafe { &*runtime };
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state.armed || !state.in_update || !state.initialized {
        return;
    }
    match read(runtime.api, object) {
        Ok(RemovalReason::Shield(reason, position)) => {
            state.shield_removal_reasons.insert(object as usize, reason);
            if let Some(birth) = state
                .shield_births
                .iter_mut()
                .rev()
                .find(|birth| birth.pointer == object as usize)
            {
                birth.destroyed_position = Some(position);
            }
        }
        Ok(RemovalReason::Terrain(reason, position)) => {
            let pointer = object as usize;
            if !state.live_terrain_pointers.remove(&pointer) {
                state.fail(format!(
                    "RangeItem.Remove saw non-live terrain at 0x{pointer:x}"
                ));
                return;
            }
            let Some(&terrain_id) = state.terrain_ids.get(&pointer) else {
                state.fail(format!(
                    "RangeItem.Remove saw unnumbered terrain at 0x{pointer:x}"
                ));
                return;
            };
            state.terrain_removals.push(TerrainRemoval {
                terrain_id,
                position,
                reason,
            });
        }
        Err(error) => state.fail(format!("removal reason trace failed: {error}")),
    }
}

fn record_actor_death(actor: *mut Object, kind: ObjectKind) {
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() {
        return;
    }
    // SAFETY: runtime is boxed for the adapter process lifetime.
    let runtime = unsafe { &*runtime };
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state.armed || !state.in_update || !state.initialized {
        return;
    }
    let pointer = actor as usize;
    let active_damage_context = ACTIVE_DAMAGE_CONTEXT.with(Cell::get);
    let reference = object_ref_from_pointer(pointer, &state).filter(|r| r.kind == kind);
    if reference.is_none() && kind == ObjectKind::Building {
        return;
    }
    if let Some(reference) = reference
        && !state.emitted_deaths.insert(reference)
    {
        state.fail(format!(
            "{kind:?} {} emitted OnDead more than once, the second time as a {} at 0x{pointer:x}",
            reference.id,
            native_class_name(pointer)
        ));
        return;
    }
    let previous = reference.and_then(|reference| state.last_damage_sources.remove(&reference));
    let death = state.provenance.deaths.remove(&pointer);
    let attribution = active_damage_context
        .filter(|context| context.source.is_some())
        .map(|context| DamageAttribution {
            source: context.source,
            source_team_id: context.source_team_id,
        })
        .or(previous)
        .or_else(|| {
            // DeadEffectSystem calls OnDead after the hit's attribution scope
            // ended. An unnumbered unit's last hit is still in this tick's
            // unresolved traces, keyed by its native pointer.
            state.traces.iter().rev().find_map(|trace| match trace {
                NativeTrace::DamageUnresolved {
                    target,
                    source,
                    source_team_id,
                    ..
                } if *target == pointer => Some(DamageAttribution {
                    source: *source,
                    source_team_id: *source_team_id,
                }),
                _ => None,
            })
        })
        .unwrap_or_default();
    let (reason, attribution) = causes::unit_death(death, attribution);
    let result = (|| {
        let transform = invoke_object(runtime.api, actor, "GetFightTransform")?;
        let position = vec3(invoke_value::<FixedVec3>(
            runtime.api,
            transform,
            "GetPositionInt3D",
        )?);
        state.traces.push(match (kind, reference) {
            (ObjectKind::Unit, Some(reference)) => NativeTrace::UnitDied {
                reason,
                unit_id: reference.id,
                position,
                source: attribution.source,
                source_team_id: attribution.source_team_id,
            },
            (ObjectKind::Unit, None) => NativeTrace::UnitDiedUnresolved {
                reason,
                unit: pointer,
                position,
                source: attribution.source,
                source_team_id: attribution.source_team_id,
            },
            (ObjectKind::Building, Some(reference)) => NativeTrace::BuildingDestroyed {
                building_id: reference.id,
                position,
                reason: if matches!(death, Some(causes::Death::TeamDefeated)) {
                    BuildingDestroyedReason::TeamDefeated
                } else {
                    BuildingDestroyedReason::Combat
                },
                attribution,
            },
            _ => unreachable!(),
        });
        Ok::<(), String>(())
    })();
    if let Err(error) = result {
        state.fail(format!("{kind:?}.OnDead trace failed: {error}"));
    }
}

fn resolve_projectile_channel(
    api: Api,
    owner: *mut Object,
    fight_skill: usize,
    skill_index: i32,
) -> Result<(u16, i32), String> {
    if owner.is_null() || fight_skill == 0 {
        return Err("projectile skill channel has a null owner or skill".to_owned());
    }
    let all_skills = invoke_object(api, owner, "GetSkills")?;
    let skill_count = list_count(api, all_skills, i32::from(u16::MAX))?;
    let mut skill_slot = None;
    for slot in 0..skill_count {
        if list_item(api, all_skills, slot)? as usize == fight_skill {
            skill_slot =
                Some(u16::try_from(slot).map_err(|_| "projectile skill slot overflow".to_owned())?);
            break;
        }
    }
    let skill_slot = skill_slot.ok_or_else(|| {
        format!("projectile FightSkill is absent from owner GetSkills (index {skill_index})")
    })?;
    let weapons = invoke_object(api, fight_skill as *mut Object, "GetWeapons")?;
    let weapon_count = list_count(api, weapons, 1_024)?;
    let list_candidate = (0..weapon_count)
        .contains(&skill_index)
        .then(|| list_item(api, weapons, skill_index))
        .transpose()?
        .map(|weapon| {
            let weapon_data = invoke_object(api, weapon, "GetWeaponData")?;
            invoke_value::<i32>(api, weapon_data, "get_Index")
        })
        .transpose()?;
    let mut indexed_candidate = None;
    for index in 0..weapon_count {
        let weapon = list_item(api, weapons, index)?;
        let weapon_data = invoke_object(api, weapon, "GetWeaponData")?;
        let weapon_index = invoke_value::<i32>(api, weapon_data, "get_Index")?;
        if weapon_index == skill_index {
            indexed_candidate = Some(weapon_index);
            break;
        }
    }
    let weapon_index = match (list_candidate, indexed_candidate) {
        (Some(list), Some(indexed)) if list != indexed => {
            return Err(format!(
                "projectile skill index {skill_index} ambiguously maps to weapon indices {list} and {indexed}"
            ));
        }
        (Some(index), _) | (_, Some(index)) => index,
        (None, None) => {
            return Err(format!(
                "projectile skill index {skill_index} is absent from {weapon_count} weapons"
            ));
        }
    };
    Ok((skill_slot, weapon_index))
}

fn record_projectile_release(controller: *mut Object) {
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() {
        return;
    }
    // SAFETY: runtime is boxed for the process lifetime.
    let runtime = unsafe { &*runtime };
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state.armed || !state.in_update || !state.initialized {
        return;
    }
    let result = (|| {
        let projectile = invoke_object(runtime.api, controller, "GetFightProjectile")?;
        let pointer = projectile as usize;
        let id = match state.projectile_ids.get(&pointer) {
            Some(id) => *id,
            None => allocate(&mut state.next_projectile_id, "projectile")?,
        };
        state.projectile_ids.entry(pointer).or_insert(id);
        let owner = runtime
            .api
            .invoke(projectile, "GetOwner", &mut [])
            .map_err(|error| error.to_string())? as usize;
        if owner == 0 {
            provenance::missile(runtime.api, &mut state, projectile, id)?;
        }
        let target = runtime
            .api
            .invoke(projectile, "GetTarget", &mut [])
            .map_err(|error| error.to_string())? as usize;
        let channel = ACTIVE_PROJECTILE_CHANNEL
            .with(Cell::get)
            .map(|(fight_skill, skill_index)| {
                resolve_projectile_channel(
                    runtime.api,
                    owner as *mut Object,
                    fight_skill,
                    skill_index,
                )
            })
            .transpose()?;
        state
            .projectile_skill_slots
            .insert(id, channel.map(|value| value.0));
        state.traces.push(NativeTrace::ProjectileReleased {
            projectile_id: id,
            owner,
            target,
            skill_slot: channel.map(|value| value.0),
            weapon_index: channel.map(|value| value.1),
        });
        Ok::<(), String>(())
    })();
    if let Err(error) = result {
        state.fail(format!("projectile release trace failed: {error}"));
    }
}

fn record_projectile_removal(controller: *mut Object, intercepted: bool) {
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() {
        return;
    }
    // SAFETY: runtime is boxed for the process lifetime.
    let runtime = unsafe { &*runtime };
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state.armed || !state.in_update || !state.initialized {
        return;
    }
    let result = (|| {
        let projectile = invoke_object(runtime.api, controller, "GetFightProjectile")?;
        let pointer = projectile as usize;
        let id = match state.projectile_ids.get(&pointer) {
            Some(id) => *id,
            None => allocate(&mut state.next_projectile_id, "projectile")?,
        };
        state.projectile_ids.entry(pointer).or_insert(id);
        let owner = runtime
            .api
            .invoke(projectile, "GetOwner", &mut [])
            .map_err(|error| error.to_string())? as usize;
        let target = runtime
            .api
            .invoke(projectile, "GetTarget", &mut [])
            .map_err(|error| error.to_string())? as usize;
        let transform = invoke_object(runtime.api, projectile, "GetFightTransform")?;
        let position = vec3(invoke_value::<FixedVec3>(
            runtime.api,
            transform,
            "GetPositionInt3D",
        )?);
        let absorbed_by = state.pending_projectile_absorptions.remove(&id);
        let absorbed_by_pointer = state.pending_projectile_absorption_pointers.remove(&id);
        if intercepted && (absorbed_by.is_some() || absorbed_by_pointer.is_some()) {
            return Err("intercepted projectile also has a pending shield absorption".into());
        }
        state.traces.push(NativeTrace::ProjectileRemoved {
            projectile_id: id,
            owner,
            target,
            position,
            intercepted,
            absorbed_by,
            absorbed_by_pointer,
        });
        state.projectile_ids.remove(&pointer);
        state.projectile_skill_slots.remove(&id);
        Ok::<(), String>(())
    })();
    if let Err(error) = result {
        state.fail(format!("projectile removal trace failed: {error}"));
    }
}

fn record_damage(
    context: DamageContext,
    target: *mut Object,
    advanced_shield: *mut Object,
    result: i32,
) {
    let mut state = capture_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state.armed || !state.in_update || result <= 0 {
        return;
    }
    let recorded = (|| {
        let target_pointer = if advanced_shield.is_null() {
            target as usize
        } else {
            advanced_shield as usize
        };
        // A unit or shield that joins the fight takes damage within the tick
        // it arrives, before the tick's snapshot has numbered it.
        let Some(target) = object_ref_from_pointer(target_pointer, &state) else {
            let shield =
                !advanced_shield.is_null() || is_native_shield(target_pointer, &state.metadata);
            if shield
                && let Some(projectile) = context
                    .provider
                    .filter(|value| value.kind == ObjectKind::Projectile)
            {
                state
                    .pending_projectile_absorption_pointers
                    .insert(projectile.id, target_pointer);
            }
            state.traces.push(NativeTrace::DamageUnresolved {
                source: context.source,
                source_team_id: context.source_team_id,
                target: target_pointer,
                amount: result,
                projectile: context.projectile(),
                skill_slot: context.skill_slot,
            });
            return Ok(());
        };
        if matches!(target.kind, ObjectKind::Unit | ObjectKind::Building)
            && !state.emitted_deaths.contains(&target)
        {
            state.last_damage_sources.insert(
                target,
                DamageAttribution {
                    source: context.source,
                    source_team_id: context.source_team_id,
                },
            );
        }
        if target.kind == ObjectKind::Shield
            && let Some(projectile) = context
                .provider
                .filter(|value| value.kind == ObjectKind::Projectile)
        {
            state
                .pending_projectile_absorptions
                .insert(projectile.id, target);
        }
        state.traces.push(NativeTrace::Damage {
            source: context.source,
            source_team_id: context.source_team_id,
            target,
            amount: result,
            projectile: context.projectile(),
            skill_slot: context.skill_slot,
        });
        Ok::<(), String>(())
    })();
    if let Err(error) = recorded {
        state.fail(format!("damage trace failed: {error}"));
    }
}

fn recording_context(runtime: &Runtime) -> Result<(String, DurableContext), String> {
    let current_match = capture_match(runtime);
    let round = runtime
        .api
        .invoke_value::<i32>(current_match, "get_RoundCount", &mut [])
        .map_err(|error| error.to_string())?;
    if round <= 0 {
        return Err(format!("invalid combat round {round}"));
    }
    let application = runtime
        .api
        .class("UnityEngine.CoreModule.dll", "UnityEngine", "Application")
        .map_err(|error| error.to_string())?;
    let version = runtime
        .api
        .invoke_static(application, "get_version", &mut [])
        .and_then(|value| runtime.api.string_to_rust(value.cast()))
        .map_err(|error| error.to_string())?;
    let random = invoke_object(runtime.api, current_match, "GetRandom")?;
    let match_seed = invoke_value::<i32>(runtime.api, random, "GetSeed")?;
    Ok((
        version,
        DurableContext {
            logic_step: Rational {
                numerator: 1,
                denominator: 20,
            },
            time_units_per_second: TIME_UNITS_PER_SECOND,
            combat_round: u32::try_from(round).map_err(|_| "combat round overflow".to_owned())?,
            match_seed,
        },
    ))
}

struct RawUnit {
    pointer: usize,
    formation: usize,
    mech_lock_target: usize,
    /// Each enabled skill's lock and attack target, by its index in
    /// `state.skills`, still to be numbered.
    skill_targets: Vec<(usize, usize, usize)>,
    /// Each of `state.buffs`' `Buff.source`, still to be numbered.
    buff_sources: Vec<usize>,
    state: LiveUnitState,
    target_refs: Option<RawTargetRefs>,
    /// The model's animator layers, each row's unit still to be numbered.
    poses: Vec<UnitPose>,
}

struct RawTargetRefs {
    mech_lock_target: usize,
    normal_skill_fields_available: bool,
    skill_lock_target: usize,
    skill_attack_target: usize,
    skill_state: Option<String>,
    skill_attack_phase: Option<&'static str>,
    skill_is_idle: Option<bool>,
}

/// The fields that name a skill's state machine state, resolved once.
#[derive(Clone, Copy, Debug)]
struct SkillStateFields {
    state_controller: usize,
    state_fsm: usize,
    fsm_current: usize,
    attack_controller: usize,
    current: usize,
    before: usize,
    attacking: usize,
    after: usize,
    is_idle: usize,
    attack_time: usize,
    attack_interval: usize,
    perform_count: usize,
}

struct RawBuilding {
    pointer: usize,
    state: BuildingState,
    /// A searching construction's `FightSkill.lockTarget`, resolved once
    /// every object is numbered; 0 for none.
    skill_lock: usize,
}

// Capture-local identity is independent of layout order and native counters.
// Existing pointer -> ID bindings survive later snapshots and object removal.
fn sort_buildings(buildings: &mut [RawBuilding]) -> Result<(), String> {
    let key = |building: &RawBuilding| {
        let state = &building.state;
        (
            state.team_id,
            state.building_type_id,
            state.position.x,
            state.position.y,
            state.position.z,
        )
    };
    buildings.sort_by_key(key);
    if buildings
        .windows(2)
        .any(|pair| key(&pair[0]) == key(&pair[1]))
    {
        return Err("ambiguous building identity: duplicate team/type/position".into());
    }
    Ok(())
}

#[derive(Clone)]
struct RawShield {
    pointer: usize,
    owner: usize,
    state: ShieldState,
}

struct ShieldBirth {
    pointer: usize,
    team_id: u32,
    source_kind: ShieldSourceKind,
    position: QVec3,
    destroyed_position: Option<QVec3>,
}

#[derive(Clone, Copy)]
pub(super) struct TerrainBirth {
    pub(super) terrain_id: u64,
    pub(super) team_id: Option<u32>,
    pub(super) terrain_type: TerrainType,
    pub(super) position: QVec3,
    pub(super) radius: i64,
}

#[derive(Clone, Copy)]
struct TerrainRemoval {
    terrain_id: u64,
    position: QVec3,
    reason: TerrainRemovedReason,
}

#[derive(Clone, Copy)]
struct RawTerrainApplication {
    unit_pointer: usize,
    elapsed: i32,
}

struct CapturedSnapshot {
    native_tick: u64,
    world: WorldSnapshot,
    instrument: InstrumentRows,
}

/// Reads the replay layout from the match's deployment objects before entering combat.
///
/// This deliberately does not consume the just-captured `WorldSnapshot`: `CardElement` and
/// `ConstructionElement` retain the side-local placement, level, rotation and equipment data
/// that the fight representation no longer exposes directly. The caller caches the resulting
/// YAML before `Match.ChangeProcessState` consumes the deployment state.
fn read_native_layout(
    runtime: &Runtime,
    context: &DurableContext,
    metadata: &Metadata,
    opening_next_units: Option<[i32; 2]>,
) -> Result<Layout, String> {
    let round = i32::try_from(context.combat_round)
        .map_err(|_| format!("round {} exceeds layout range", context.combat_round))?;
    let layout = read_native_layout_inner(
        runtime,
        round,
        context.match_seed,
        metadata,
        opening_next_units,
    )?;
    let layout = layout.normalized();
    mechcore_document::compile_layout(layout.clone())
        .map_err(|error| format!("invalid native layout: {error}"))?;
    Ok(layout)
}

fn read_native_layout_inner(
    runtime: &Runtime,
    round: i32,
    seed: i32,
    metadata: &Metadata,
    opening_next_units: Option<[i32; 2]>,
) -> Result<Layout, String> {
    let current = capture_match(runtime);
    if current.is_null() {
        return Err("active match disappeared while reading the embedded layout".into());
    }
    let player_manager = invoke_object(runtime.api, current, "GetPlayerManager")
        .map_err(|error| format!("Match.GetPlayerManager: {error}"))?;
    let controllers = invoke_object(runtime.api, player_manager, "GetPlayerControllers")?;
    let super_deployment =
        find_match_module(runtime.api, current, "GameRiver", "SuperDeploymentSystem")?;
    let shield_system = find_match_module(
        runtime.api,
        runtime.current_fight(),
        "GameRiver.Fight",
        "AdvancedEnergyShieldSystem",
    )?;
    let range_item_system = find_match_module(
        runtime.api,
        runtime.current_fight(),
        "GameRiver.Fight",
        "RangeItemSystem",
    )?;
    let mut sides: [Option<Side>; 2] = [None, None];
    for index in 0..list_count(runtime.api, controllers, 32)? {
        let player_controller = list_item(runtime.api, controllers, index)?;
        let team = invoke_value::<i32>(runtime.api, player_controller, "GetTeamIndex")?;
        let team = usize::try_from(team).map_err(|_| "negative native team index".to_owned())?;
        if team >= sides.len() {
            return Err(format!("unsupported native team index {team}"));
        }
        if sides[team].is_some() {
            return Err(format!("duplicate native team index {team}"));
        }
        let mut side = read_native_side(
            runtime.api,
            player_controller,
            super_deployment,
            shield_system,
            range_item_system,
            team,
            metadata,
        )
        .map_err(|error| format!("team {team}: {error}"))?;
        // From round two, the allocator separates inherited units, officer
        // deliveries and additions. Round one's synthetic snapshot can already
        // hold legacy units: keep the native old-unit flag read below. The real
        // advance team has no old-unit flag and remains joined.
        if let Some(next_units) = opening_next_units
            && round > 1
        {
            mechcore_document::project::assign_sources(&mut side, next_units[team], round)
                .map_err(|error| format!("team {team}: {error}"))?;
            for unit in &mut side.units {
                if unit.source != mechcore_document::UnitSource::Legacy {
                    unit.record_position = None;
                    unit.record_rotated = None;
                }
            }
        }
        sides[team] = Some(side);
    }
    let layout = Layout {
        kind: DocumentKind::Layout,
        game_build: mechcore_document::game_build().to_owned(),
        map_id: Some(invoke_value::<i32>(
            runtime.api,
            invoke_object(runtime.api, current, "GetBattleInfo")?,
            "get_MapID",
        )?),
        seed: Some(seed),
        round,
        blue: sides[0]
            .take()
            .ok_or_else(|| "native layout has no blue side".to_owned())?,
        red: sides[1]
            .take()
            .ok_or_else(|| "native layout has no red side".to_owned())?,
    };
    Ok(layout)
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn read_native_side(
    api: Api,
    controller: *mut Object,
    super_deployment: *mut Object,
    shield_system: *mut Object,
    range_item_system: *mut Object,
    team: usize,
    metadata: &Metadata,
) -> Result<Side, String> {
    let unit_manager = invoke_object(api, controller, "GetUnitManager")?;
    let elements = invoke_object(api, unit_manager, "GetUnits")?;
    let unit_count = list_count(api, elements, 10_000)?;
    let mut indexed_units = Vec::with_capacity(
        usize::try_from(unit_count).map_err(|_| "negative native unit count".to_owned())?,
    );
    for index in 0..unit_count {
        let unit = list_item(api, elements, index)?;
        let native_id = invoke_value::<i32>(api, unit, "GetID")?;
        let (type_name, _) = unit_type_from_id(native_id)
            .ok_or_else(|| format!("unknown unit type ID {native_id}"))?;
        let native_level = invoke_value::<i32>(api, unit, "GetLevel")?;
        let displayed_level = native_level
            .checked_add(1)
            .ok_or_else(|| format!("unit type {native_id} level overflow"))?;
        let mech_team = invoke_object(api, unit, "GetMechTeam")?;
        let exp = invoke_value::<i32>(api, mech_team, "GetExpInt")?;
        let map_element = invoke_object(api, unit, "GetMapElement")?;
        let position = invoke_value::<MapVector>(api, map_element, "GetPosition")?;
        let rotated = invoke_value::<bool>(api, map_element, "IsRotate")?;
        let worn = invoke_object(api, unit, "GetEquipments")?;
        let equipment = (0..list_count(api, worn, 16)?)
            .map(|slot| invoke_value::<i32>(api, list_item(api, worn, slot)?, "GetID"))
            .collect::<Result<Vec<_>, _>>()?;
        let travelling = api
            .invoke_value::<bool>(
                super_deployment,
                "IsTravellingUnit",
                &mut [object_argument(unit)],
            )
            .map_err(|error| error.to_string())?;
        let (x, y) = side_local_position(position, team)?;
        let old = invoke_value::<bool>(api, mech_team, "IsOldUnit")?;
        let record_map = if old {
            api.call0::<*mut Object>(unit, "GetRecordMapElement")
                .map_err(|error| error.to_string())?
        } else {
            ptr::null_mut()
        };
        let record_position = if record_map.is_null() {
            None
        } else {
            let recorded = invoke_value::<MapVector>(api, record_map, "GetPosition")?;
            let (record_x, record_y) = side_local_position(recorded, team)?;
            Some(Position {
                x: record_x,
                y: record_y,
            })
            .filter(|recorded| *recorded != Position { x, y })
        };
        let record_rotated = if record_map.is_null() {
            None
        } else {
            Some(invoke_value::<bool>(api, record_map, "IsRotate")?)
                .filter(|recorded| *recorded != rotated)
        };
        let native_index = api
            .invoke_value::<i32>(unit_manager, "GetUnitIndex", &mut [object_argument(unit)])
            .map_err(|error| error.to_string())?;
        let exp = Experience::of(exp, &type_name, displayed_level)?;
        indexed_units.push((
            native_index,
            UnitPlacement {
                record_position,
                record_rotated,
                type_name,
                index: native_index,
                position: Position { x, y },
                level: Some(displayed_level),
                exp,
                rotated: Some(rotated),
                equipments: equipment,
                travelling: Some(travelling),
                source: if old {
                    mechcore_document::UnitSource::Legacy
                } else {
                    mechcore_document::UnitSource::Joined
                },
            },
        ));
    }
    indexed_units.sort_by_key(|(index, _)| *index);
    let native_indices = indexed_units
        .iter()
        .map(|(index, _)| *index)
        .collect::<Vec<_>>();
    validate_native_indices("unit", &native_indices)?;
    let formations = indexed_units
        .into_iter()
        .map(|(_, formation)| formation)
        .collect::<Vec<_>>();

    let constructions = read_native_constructions(api, controller, team)?;
    let (contraptions, standing_shields) =
        read_native_contraptions(api, controller, team, shield_system, metadata)?;
    // What earlier releases left standing comes first, shields before oil,
    // and this round's releases follow in release order.
    let mut battle_skills: Vec<BattleSkillEntry> = standing_shields
        .into_iter()
        .map(|position| BattleSkillEntry::Standing(Standing::Shield { position }))
        .collect();
    battle_skills.extend(
        read_native_standing_oil(api, controller, range_item_system, team, metadata)?
            .into_iter()
            .map(|(_, area)| BattleSkillEntry::Standing(Standing::Oil(area))),
    );
    battle_skills.extend(
        read_native_battle_skills(api, controller, team)?
            .into_iter()
            .map(|(_, _, release)| BattleSkillEntry::Release(release)),
    );
    let officers = read_native_officers(api, controller)?;
    Ok(Side {
        officers: officers
            .iter()
            .copied()
            .filter(|officer| chain_blueprint(*officer).is_none())
            .collect(),
        techs: read_native_unit_technologies(api, controller)?,
        // A chain blueprint's officer is read back as its blueprint.
        blueprints: officers
            .iter()
            .filter_map(|officer| chain_blueprint(*officer))
            .collect(),
        energy_tower_skills: read_native_energy_tower_skills(api, controller)?,
        tower_strengthen_levels: mechcore_document::territory::doc_tower_levels(
            team == 1,
            &read_native_tower_strengthen_levels(api, controller)?,
        )?,
        units: formations,
        recovered: Vec::new(),
        constructions,
        contraptions,
        battle_skills,
    })
}

#[allow(clippy::too_many_lines)]
fn read_native_standing_oil(
    api: Api,
    player_controller: *mut Object,
    range_item_system: *mut Object,
    team: usize,
    metadata: &Metadata,
) -> Result<Vec<(usize, OilArea)>, String> {
    struct TerrainGroup {
        provider: usize,
        point_count: usize,
        centers: BTreeMap<u32, [i64; 3]>,
        grid_rows: BTreeMap<u32, Vec<u32>>,
    }

    let fight_team_controller = invoke_object(api, player_controller, "GetFightTeamController")?;
    let mut groups = Vec::<TerrainGroup>::new();
    let mut group_by_provider = BTreeMap::<usize, usize>::new();
    for type_tag in 0_i32..=5 {
        let mut type_argument = type_tag;
        let controller = api
            .invoke(
                range_item_system,
                "GetRangeItemController",
                &mut [argument(&mut type_argument)],
            )
            .map_err(|error| error.to_string())?;
        if controller.is_null() {
            continue;
        }
        let items = invoke_object(api, controller, "GetItems")?;
        for index in 0..list_count(api, items, 10_000)? {
            let item = list_item(api, items, index)?;
            if invoke_object(api, item, "GetTeamController")? != fight_team_controller {
                continue;
            }
            if type_tag != 1 {
                return Err(format!(
                    "unsupported retained terrain type {type_tag} for team {team}"
                ));
            }
            let provider = invoke_object(api, item, "GetProvider")?;
            if provider.is_null() || invoke_value::<i32>(api, provider, "GetID")? != 400_002 {
                return Err("retained oil terrain provider is not Sticky Oil Bomb 400002".into());
            }
            let radius = invoke_value::<FixedPoint>(api, item, "GetRange")?.raw;
            if radius != 30 * FIXED_ONE_RAW {
                return Err(format!(
                    "retained oil terrain has radius {radius}, expected 30 m"
                ));
            }
            let round = invoke_value::<i32>(api, item, "get_Round")?;
            let duration = invoke_value::<i32>(api, item, "GetDuration")?;
            if round <= 0 || duration <= round {
                return Err(format!(
                    "retained oil terrain is not a live cross-round item: round={round}, duration={duration}"
                ));
            }
            let native_index = invoke_value::<i32>(api, item, "get_Index")?;
            let center = invoke_value::<FixedVec3>(api, item, "GetPosition")?;
            if center.y.raw != 0 {
                return Err(format!(
                    "retained oil terrain has non-ground height {}",
                    center.y.raw
                ));
            }
            let point_count = invoke_value::<i32>(api, provider, "GetSubEffectCount")?;
            if point_count != 7 || !(0..point_count).contains(&native_index) {
                return Err(format!(
                    "retained oil terrain has index {native_index} for point count {point_count}, expected seven points"
                ));
            }
            let mut grid_rows = if invoke_value::<bool>(api, item, "IsGridMode")? {
                let grid = read_terrain_grid(api, item, metadata)?;
                if grid.size_x != 12 || grid.size_y != 12 || grid.rows.len() != 12 {
                    return Err(format!(
                        "retained oil terrain grid is {}x{}, expected 12x12",
                        grid.size_x, grid.size_y
                    ));
                }
                grid.rows
            } else {
                Vec::new()
            };
            if team != 0 {
                grid_rows = crate::operations::rotate_terrain_grid_rows(&grid_rows);
            }
            let group_index =
                if let Some(&group_index) = group_by_provider.get(&(provider as usize)) {
                    group_index
                } else {
                    let group_index = groups.len();
                    groups.push(TerrainGroup {
                        provider: provider as usize,
                        point_count: usize::try_from(point_count)
                            .map_err(|_| "negative oil terrain point count".to_owned())?,
                        centers: BTreeMap::new(),
                        grid_rows: BTreeMap::new(),
                    });
                    group_by_provider.insert(provider as usize, group_index);
                    group_index
                };
            let point_index = u32::try_from(native_index)
                .map_err(|_| "negative retained oil terrain index".to_owned())?;
            if groups[group_index]
                .centers
                .insert(point_index, [center.x.raw, center.y.raw, center.z.raw])
                .is_some()
            {
                return Err(format!(
                    "duplicate retained oil terrain point index {native_index}"
                ));
            }
            if groups[group_index]
                .grid_rows
                .insert(point_index, grid_rows)
                .is_some()
            {
                return Err(format!(
                    "duplicate retained oil terrain point index {native_index}"
                ));
            }
        }
    }
    groups
        .into_iter()
        .map(|mut group| -> Result<(usize, OilArea), String> {
            let start = group.centers.get(&0).ok_or_else(|| {
                "live retained-oil export requires surviving native endpoint index 0".to_owned()
            })?;
            let end_index = u32::try_from(group.point_count - 1)
                .map_err(|_| "oil terrain point count exceeds u32".to_owned())?;
            let end = group.centers.get(&end_index).ok_or_else(|| {
                format!(
                    "live retained-oil export requires surviving native endpoint index {end_index}"
                )
            })?;
            for (&index, center) in &group.centers {
                for axis in [0, 2] {
                    let delta = i128::from(end[axis]) - i128::from(start[axis]);
                    let expected =
                        i128::from(start[axis]) + delta * i128::from(index) / i128::from(end_index);
                    // CalculateAttackPositions normalizes and clamps a fixed-point
                    // vector, so its intermediate points differ slightly from
                    // component-wise linear interpolation. This 2^-16 m bound
                    // only rejects centers that cannot belong to the endpoint line.
                    if (i128::from(center[axis]) - expected).abs() > 65_536 {
                        return Err(format!(
                            "retained oil point {index} is inconsistent with its endpoint line"
                        ));
                    }
                }
            }
            let mut control_points = Vec::with_capacity(2);
            for (label, center) in [("start", start), ("end", end)] {
                // The first centre is the start point itself. The last is the
                // start plus the clamped path, which the fixed-point step
                // leaves a fraction of a millimetre off the end point: the
                // round-one Sticky Oil Bomb from (-60, -40) to (60, -40)
                // lands its seventh oil 518 raw past x = 60.
                let metres = |raw: i64| -> Result<i32, String> {
                    let whole = (raw + FIXED_ONE_RAW / 2).div_euclid(FIXED_ONE_RAW);
                    if (raw - whole * FIXED_ONE_RAW).abs() > 65_536 {
                        return Err(format!(
                            "retained oil {label} point {center:?} is not on a whole metre"
                        ));
                    }
                    i32::try_from(whole).map_err(|_| format!("retained oil {label} exceeds i32"))
                };
                let world = MapVector {
                    x: metres(center[0])?,
                    y: metres(center[2])?,
                };
                let (x, y) = side_local_position(world, team)?;
                control_points.push(Position { x, y });
            }
            if group.grid_rows.len() == group.point_count
                && group.grid_rows.values().all(Vec::is_empty)
            {
                group.grid_rows.clear();
            }
            Ok((
                group.provider,
                OilArea {
                    control_points,
                    grid_rows: group.grid_rows,
                },
            ))
        })
        .collect::<Result<Vec<_>, _>>()
}

fn validate_native_indices(kind: &str, indices: &[i32]) -> Result<(), String> {
    let mut previous = None;
    for native_index in indices.iter().copied() {
        if native_index < 0 {
            return Err(format!("native {kind} index is negative: {native_index}"));
        }
        if previous == Some(native_index) {
            return Err(format!("duplicate native {kind} index {native_index}"));
        }
        previous = Some(native_index);
    }
    Ok(())
}

fn find_match_module(
    api: Api,
    current: *mut Object,
    namespace: &str,
    name: &str,
) -> Result<*mut Object, String> {
    let modules = invoke_object(api, current, "GetModules")?;
    let mut found: *mut Object = ptr::null_mut();
    for index in 0..list_count(api, modules, 256)? {
        let module = list_item(api, modules, index)?;
        let class = api
            .object_class(module)
            .ok_or_else(|| "match module has no runtime class".to_owned())?;
        if api.class_namespace(class) != namespace || api.class_name(class) != name {
            continue;
        }
        if !found.is_null() {
            return Err(format!("duplicate match module {namespace}.{name}"));
        }
        found = module;
    }
    if found.is_null() {
        Err(format!("match module {namespace}.{name} is absent"))
    } else {
        Ok(found)
    }
}

/// Reads the Officers a side holds, as a multiset.
///
/// An Officer card that may be taken again stacks, so the same ID can appear
/// more than once and each copy is another application of its effect.
///
/// `OfficerManager` keeps two lists and `AddOfficer` routes by a property of
/// the Officer itself, so both are read. The Research Center's enhancement
/// Officers are of the invisible kind, and reading only `GetOfficers` would
/// drop one that a layout had just installed: the side would hold it, and a
/// capture of that same side would deny it.
///
/// The two enhancement chains are then the one place a duplicate is not a
/// stack: their Officer is named once however the chain got there, so a
/// blueprint's product joins only if the lists do not already carry it.
fn read_native_officers(api: Api, controller: *mut Object) -> Result<Vec<i32>, String> {
    let manager = invoke_object(api, controller, "GetOfficerManager")?;
    let mut ids = Vec::new();
    for getter in ["GetOfficers", "GetInvisibleOfficers"] {
        let officers = invoke_object(api, manager, getter)?;
        for index in 0..list_count(api, officers, 10_000)? {
            let id = invoke_value::<i32>(api, list_item(api, officers, index)?, "GetID")?;
            if id <= 0 {
                return Err(format!("invalid native officer ID {id}"));
            }
            ids.push(id);
        }
    }
    for id in read_blueprint_officers(api, controller)? {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// The active technologies of every unit the side has a
/// `UnitTechnologyManager` for, read from `TechnologyManager.technologyManagers`.
fn read_native_unit_technologies(api: Api, controller: *mut Object) -> Result<Vec<i32>, String> {
    let technology_manager = invoke_object(api, controller, "GetTechnologyManager")?;
    let class = api
        .object_class(technology_manager)
        .ok_or("TechnologyManager has no class")?;
    let field = api
        .field(class, "technologyManagers")
        .map_err(|error| error.to_string())?;
    let managers: *mut Object = api
        .field_value(technology_manager, field)
        .map_err(|error| error.to_string())?;
    if managers.is_null() {
        return Err("TechnologyManager.technologyManagers is null".into());
    }
    let mut active = BTreeSet::new();
    for (unit_id, manager) in api
        .dictionary_entries::<i32, usize>(managers)
        .map_err(|error| error.to_string())?
    {
        let manager = manager as *mut Object;
        if manager.is_null() {
            return Err(format!("unit {unit_id} has a null UnitTechnologyManager"));
        }
        let technologies = invoke_object(api, manager, "GetTechnologies")?;
        for index in 0..list_count(api, technologies, 10_000)? {
            let technology = list_item(api, technologies, index)?;
            if !invoke_value::<bool>(api, technology, "IsActive")? {
                continue;
            }
            let id = invoke_value::<i32>(api, technology, "GetID")?;
            if id <= 0 || !active.insert(id) {
                return Err(format!("invalid or duplicate active technology ID {id}"));
            }
        }
    }
    Ok(active.into_iter().collect())
}

/// Reads the Research Center enhancement chains as the Officers they grant.
///
/// The native blueprint list is not read. A layout names an attack or defense
/// enhancement by its blueprint, and the capture recovers that blueprint from
/// the Officer the chain hands out, which is what a fight sees.
/// `OfficerManager` normally lists that Officer already, so this repeats what
/// the officer read found; it is here so that a capture still names the
/// enhancement if the two ever disagree, and so that a chain caught
/// mid-research fails the capture rather than reporting a level it does not
/// hold yet.
fn read_blueprint_officers(api: Api, controller: *mut Object) -> Result<Vec<i32>, String> {
    let manager = invoke_object(api, controller, "GetBlueprintManager")?;
    let mut officers = Vec::new();
    for (first, second, label, granted) in [
        (4, 401, "attack", ATTACK_ENHANCEMENT_OFFICERS),
        (5, 501, "defense", DEFENSE_ENHANCEMENT_OFFICERS),
    ] {
        let level = read_blueprint_level(api, manager, first, second, label)?;
        if let Some(officer) = usize::try_from(level)
            .ok()
            .and_then(|level| level.checked_sub(1))
            .and_then(|index| granted.get(index))
        {
            officers.push(*officer);
        }
    }
    Ok(officers)
}

fn read_blueprint_level(
    api: Api,
    manager: *mut Object,
    first_id: i32,
    second_id: i32,
    label: &str,
) -> Result<i32, String> {
    let first = read_blueprint_state(api, manager, first_id)?;
    let second = read_blueprint_state(api, manager, second_id)?;
    decode_blueprint_level(first, second, label)
}

fn decode_blueprint_level(
    first: Option<bool>,
    second: Option<bool>,
    label: &str,
) -> Result<i32, String> {
    match (first, second) {
        (Some(false), None) => Ok(0),
        (None, Some(false)) => Ok(1),
        (None, Some(true)) => Ok(2),
        state => Err(format!(
            "the {label} enhancement chain has invalid native state {state:?}"
        )),
    }
}

fn read_blueprint_state(
    api: Api,
    manager: *mut Object,
    mut id: i32,
) -> Result<Option<bool>, String> {
    let blueprint = api
        .invoke(manager, "GetBlueprint", &mut [argument(&mut id)])
        .map_err(|error| error.to_string())?;
    if blueprint.is_null() {
        return Ok(None);
    }
    let researching = api
        .invoke_value::<bool>(manager, "IsResearching", &mut [argument(&mut id)])
        .map_err(|error| error.to_string())?;
    if researching {
        return Err(format!(
            "enhancement blueprint {id} is still researching at capture"
        ));
    }
    invoke_value(api, blueprint, "IsActive").map(Some)
}

/// Reads the Energy Tower skills a fight can see, ascending.
///
/// The tower's other skills buy supply or discount a round's shopping, so they
/// have nothing to say to a layout and are not read here.
fn read_native_energy_tower_skills(api: Api, controller: *mut Object) -> Result<Vec<i32>, String> {
    let manager = invoke_object(api, controller, "GetEnergyTowerManager")?;
    let mut active = Vec::new();
    for id in FIGHT_VISIBLE_ENERGY_TOWER_SKILLS {
        if read_energy_tower_skill(api, manager, id)? {
            active.push(id);
        }
    }
    Ok(active)
}

fn read_energy_tower_skill(api: Api, manager: *mut Object, mut id: i32) -> Result<bool, String> {
    let skill = api
        .invoke(manager, "GetSkill", &mut [argument(&mut id)])
        .map_err(|error| error.to_string())?;
    if skill.is_null() {
        return Err(format!("energy_tower skill {id} is absent"));
    }
    invoke_value(api, skill, "IsActive")
}

/// Reads each fixed tower's strengthening level in native building-manager order.
///
/// Native `BuildingManager.buildings` (and `PAD_StrengthenTower.Index`) keys
/// the two fixed towers oppositely for blue (`[EnergyTower, ResearchCenter]`)
/// and red (`[ResearchCenter, EnergyTower]`). `capture` translates these native
/// levels via `territory::doc_tower_levels` into document `tower_strengthen_levels`
/// (`0 = energy_tower`, `1 = research_center` on both sides). What is checked
/// here is that the side holds one tower of each kind, so a build that grew a
/// third building or lost one fails loudly instead of reading the wrong tower.
fn read_native_tower_strengthen_levels(
    api: Api,
    controller: *mut Object,
) -> Result<Vec<i32>, String> {
    let manager = invoke_object(api, controller, "GetBuildingManager")?;
    let buildings = invoke_object(api, manager, "GetBuildings")?;
    let count = list_count(api, buildings, 256)?;
    let wanted = i32::try_from(TOWER_COUNT).expect("the tower count fits an index");
    if count != wanted {
        return Err(format!(
            "building manager holds {count} buildings, and a layout keys {wanted} tower levels"
        ));
    }
    let mut levels = vec![0; TOWER_COUNT];
    let mut kinds = Vec::with_capacity(TOWER_COUNT);
    for (position, level) in levels.iter_mut().enumerate() {
        let index = i32::try_from(position).expect("a tower position fits an index");
        let building = list_item(api, buildings, index)?;
        let data = invoke_object(api, building, "GetBuildingData")?;
        kinds.push(invoke_value::<i32>(api, data, "get_BuildingType")?);
        let strength = api
            .invoke(building, "GetTowerStrengthenData", &mut [])
            .map_err(|error| error.to_string())?;
        *level = if strength.is_null() {
            0
        } else {
            invoke_value::<i32>(api, strength, "GetLevel")?
        };
    }
    if !holds_each_fixed_tower_once(&kinds) {
        return Err(format!(
            "building-manager holds kinds {kinds:?}, and a side holds one of each of {:?}",
            crate::operations::FIXED_TOWER_KINDS
        ));
    }
    Ok(levels)
}

/// Whether these building kinds are the two fixed towers, one of each.
///
/// Order is deliberately not checked: it is per-side map data. Only membership
/// is, which is what makes a positional level list safe to key.
fn holds_each_fixed_tower_once(kinds: &[i32]) -> bool {
    kinds.len() == TOWER_COUNT
        && crate::operations::FIXED_TOWER_KINDS
            .iter()
            .all(|kind| kinds.iter().filter(|held| *held == kind).count() == 1)
}

/// Splits the one native shield collection into contraption shields and the
/// retained Shield Airdrops, which are commander-skill objects instead.
fn read_native_shields(
    api: Api,
    controller: *mut Object,
    team: usize,
    shield_system: *mut Object,
    metadata: &Metadata,
    record_indices: &BTreeMap<usize, i32>,
) -> Result<(Vec<ContraptionPlacement>, Vec<Position>), String> {
    let manager = invoke_object(api, controller, "GetContraptionManager")?;
    let fight_controller = invoke_object(api, controller, "GetFightTeamController")?;
    let fight_team = invoke_object(api, fight_controller, "GetTeam")?;
    let group = invoke_object(api, fight_team, "GetFightGroup")?;
    let shields = read_team_shields(
        api,
        shield_system,
        group,
        fight_controller,
        u32::try_from(team).map_err(|_| "layout shield team overflow")?,
        metadata,
    )?;
    let mut shield_id = 10_001_i32;
    let source = api
        .invoke(manager, "GetContraption", &mut [argument(&mut shield_id)])
        .map_err(|error| error.to_string())?;
    let expected_energy = invoke_value::<i32>(api, source, "GetAdvancedEnergyShieldValue")?;
    let mut airdrop_defaults = None;
    for shield in &shields {
        if shield.state.source_kind != ShieldSourceKind::CommanderSkill {
            continue;
        }
        let data = invoke_object(api, shield.pointer as *mut Object, "get_EnergyShieldData")?;
        if invoke_value::<i32>(api, data, "GetID")? != 800_001 {
            return Err("unsupported retained commander shield source ID".into());
        }
        if airdrop_defaults.is_none() {
            let source =
                crate::operations::airdrop_shield_source(api).map_err(|error| error.to_string())?;
            let handle = api.gc_handle(source).map_err(|error| error.to_string())?;
            let defaults = (|| -> Result<_, String> {
                Ok((
                    invoke_value::<FixedPoint>(api, source, "GetSubEffectRange")?.raw,
                    invoke_value::<i32>(
                        api,
                        source,
                        "GameRiver.IAdvancedEnergyShieldDataSource.GetAdvancedEnergyShieldValue",
                    )?,
                ))
            })();
            api.free_gc_handle(handle);
            airdrop_defaults = Some(defaults?);
        }
    }
    layout_shield_placements(
        shields,
        team,
        expected_energy,
        airdrop_defaults,
        record_indices,
    )
}

/// Reads this side's constructions in deployment-index order.
///
/// `ConstructionManager` keys its elements by that index and re-sorts on every
/// add, so the native list already arrives ordered; sorting here only states the
/// layout rule rather than relying on that.
fn read_native_constructions(
    api: Api,
    controller: *mut Object,
    team: usize,
) -> Result<Vec<StaticPlacement>, String> {
    let manager = invoke_object(api, controller, "GetConstructionManager")?;
    let elements = invoke_object(api, manager, "GetConstructionElements")?;
    let mut constructions = Vec::new();
    for offset in 0..list_count(api, elements, 10_000)? {
        let construction = list_item(api, elements, offset)?;
        let data = invoke_object(api, construction, "GetConstructionData")?;
        let native_id = invoke_value::<i32>(api, data, "GetID")?;
        let (type_name, _) = construction_type_from_id(native_id)
            .ok_or_else(|| format!("unknown construction type ID {native_id}"))?;
        let position = invoke_value::<MapVector>(api, construction, "GetPosition")?;
        let (x, y) = side_local_position(position, team)?;
        let native_index = api
            .invoke_value::<i32>(
                manager,
                "GetConstructionIndex",
                &mut [object_argument(construction)],
            )
            .map_err(|error| error.to_string())?;
        constructions.push(StaticPlacement {
            type_name,
            index: native_index,
            position: Position { x, y },
        });
    }
    constructions.sort_by_key(|construction| construction.index);
    validate_native_indices(
        "construction",
        &constructions
            .iter()
            .map(|construction| construction.index)
            .collect::<Vec<_>>(),
    )?;
    Ok(constructions)
}

/// Maps each live contraption object to the deployment index its release was
/// recorded under.
///
/// `ContraptionManager`'s recorder is the only place that index exists: the
/// released objects themselves do not carry it, and `PAD_ReleaseContraption`
/// cannot request one. Records outlive their objects, so this reads the index
/// for objects the live collections already decided are present, rather than
/// enumerating records to decide what exists.
fn read_contraption_record_indices(
    api: Api,
    controller: *mut Object,
) -> Result<BTreeMap<usize, i32>, String> {
    let manager = invoke_object(api, controller, "GetContraptionManager")?;
    let recorder = invoke_object(api, manager, "GetFightObjectRecorder")?;
    let mut indices = BTreeMap::new();
    // A release from an earlier round has already been moved to the history
    // list, and its objects can still be standing, so both lists are needed.
    for accessor in ["GeHistorytRecords", "GeRecords"] {
        let records = invoke_object(api, recorder, accessor)?;
        for record_position in 0..list_count(api, records, 10_000)? {
            let record = list_item(api, records, record_position)?;
            let index = invoke_value::<i32>(api, record, "get_Index")?;
            let group = invoke_object(api, record, "get_FightObjectGroup")?;
            if group.is_null() {
                continue;
            }
            let count = invoke_value::<i32>(api, group, "get_ObjectCount")?;
            for mut object_index in 0..count {
                let object = api
                    .invoke(group, "GetFightObject", &mut [argument(&mut object_index)])
                    .map_err(|error| error.to_string())?;
                if object.is_null() {
                    continue;
                }
                if indices
                    .insert(object as usize, index)
                    .is_some_and(|previous| previous != index)
                {
                    return Err(format!(
                        "contraption object appears under two record indices, one of them {index}"
                    ));
                }
            }
        }
    }
    Ok(indices)
}

fn contraption_record_index(
    indices: &BTreeMap<usize, i32>,
    object: *mut Object,
    type_name: &str,
) -> Result<i32, String> {
    indices.get(&(object as usize)).copied().ok_or_else(|| {
        format!(
            "live {type_name} has no contraption record among the {} recorded objects, so it has no deployment index",
            indices.len()
        )
    })
}

/// Reads this side's contraptions, plus the retained Shield Airdrops that share
/// the native shield collection but are commander-skill objects, not
/// contraptions.
fn read_native_contraptions(
    api: Api,
    controller: *mut Object,
    team: usize,
    shield_system: *mut Object,
    metadata: &Metadata,
) -> Result<(Vec<ContraptionPlacement>, Vec<Position>), String> {
    let fight_controller = invoke_object(api, controller, "GetFightTeamController")?;
    let record_indices = read_contraption_record_indices(api, controller)?;
    let (mut result, standing_shields) = read_native_shields(
        api,
        controller,
        team,
        shield_system,
        metadata,
        &record_indices,
    )?;

    let mine_manager = invoke_object(api, fight_controller, "GetMineManager")?;
    let mines = invoke_object(api, mine_manager, "GetLandMines")?;
    let mut seen = BTreeSet::new();
    for index in 0..list_count(api, mines, 10_000)? {
        let mine = list_item(api, mines, index)?;
        if !seen.insert(mine as usize) {
            return Err("duplicate missile in the live mine list".into());
        }
        if invoke_object(api, mine, "GetTeamController")? != fight_controller {
            return Err("live missile belongs to a different team".into());
        }
        let source = invoke_object(api, mine, "GetDataSource")?;
        let id = invoke_value::<i32>(api, source, "get_ID")?;
        if contraption_type_from_id(id).as_deref() != Some("missile") {
            return Err(format!("unsupported live mine contraption ID {id}"));
        }
        let position = vec3(invoke_value::<FixedVec3>(api, mine, "GetPosition")?);
        let index = contraption_record_index(&record_indices, mine, "missile")?;
        result.push(layout_contraption_position(
            "missile", index, position, team,
        )?);
    }

    let intercept_manager = invoke_object(api, fight_controller, "GetInterceptSourceManager")?;
    let class = api
        .object_class(intercept_manager)
        .ok_or_else(|| "intercept manager has no runtime class".to_owned())?;
    let field = api
        .field(class, "interceptControllerRecords")
        .map_err(|error| error.to_string())?;
    let records: *mut Object = api
        .field_value(intercept_manager, field)
        .map_err(|error| error.to_string())?;
    let sources = invoke_object(api, records, "GetValues")?;
    let interceptor_class = api
        .class(
            "GRFight.dll",
            "GameRiver.Fight",
            "InterceptCtrGroup_Interceptor",
        )
        .map_err(|error| error.to_string())?;
    for index in 0..list_count(api, sources, 10_000)? {
        let source = list_item(api, sources, index)?;
        if api.object_class(source) != Some(interceptor_class) {
            continue;
        }
        let interceptor = invoke_object(api, source, "get_Interceptor")?;
        if !seen.insert(interceptor as usize) {
            return Err("duplicate interceptor in the live intercept sources".into());
        }
        let building = invoke_object(api, interceptor, "get_Building")?;
        if !invoke_value::<bool>(api, building, "IsAlive")? {
            continue;
        }
        if invoke_object(api, building, "GetCurrentTeamController")? != fight_controller {
            return Err("live interceptor belongs to a different team".into());
        }
        let position = vec3(invoke_value::<FixedVec3>(api, interceptor, "GetPos")?);
        let index = contraption_record_index(&record_indices, interceptor, "interceptor")?;
        result.push(layout_contraption_position(
            "interceptor",
            index,
            position,
            team,
        )?);
    }
    result.sort_by_key(|contraption| contraption.index);
    validate_native_indices(
        "contraption",
        &result
            .iter()
            .map(|contraption| contraption.index)
            .collect::<Vec<_>>(),
    )?;
    Ok((result, standing_shields))
}

fn layout_shield_placements(
    shields: Vec<RawShield>,
    team: usize,
    expected_energy: i32,
    airdrop_defaults: Option<(i64, i32)>,
    record_indices: &BTreeMap<usize, i32>,
) -> Result<(Vec<ContraptionPlacement>, Vec<Position>), String> {
    let mut placements = Vec::new();
    let mut airdrops = Vec::new();
    for shield in shields {
        let state = shield.state;
        let isairdrop = state.source_kind == ShieldSourceKind::CommanderSkill;
        let (radius, energy) = match state.source_kind {
            ShieldSourceKind::Contraption => (70 * FIXED_ONE_RAW, expected_energy),
            ShieldSourceKind::CommanderSkill => {
                airdrop_defaults.ok_or("airdrop shield defaults are unavailable")?
            }
            _ => continue,
        };
        if shield.owner != 0
            || state.team_id as usize != team
            || state.round_policy != ShieldRoundPolicy::ResetToMax
            || radius <= 0
            || state.radius != radius
            || energy <= 0
            || state.energy.maximum != energy
        {
            return Err(
                "existing contraption shield cannot be represented by layout shield defaults"
                    .into(),
            );
        }
        if isairdrop {
            // A retained airdrop belongs to the commander-skill recorder, so it
            // has no contraption index.
            let placement = layout_contraption_position("shield", 0, state.position, team)?;
            airdrops.push(placement.position);
        } else {
            let index =
                contraption_record_index(record_indices, shield.pointer as *mut Object, "shield")?;
            placements.push(layout_contraption_position(
                "shield",
                index,
                state.position,
                team,
            )?);
        }
    }
    Ok((placements, airdrops))
}

fn layout_contraption_position(
    type_name: &str,
    index: i32,
    position: QVec3,
    team: usize,
) -> Result<ContraptionPlacement, String> {
    // Missile/interceptor placement is the XZ projection; their native object
    // may have a built-in vertical offset. Shield sphere height is significant.
    if (type_name == "shield" && position.y != 0)
        || position.x % FIXED_ONE_RAW != 0
        || position.z % FIXED_ONE_RAW != 0
    {
        return Err(format!(
            "existing {type_name} center {position:?} is not an integer layout position"
        ));
    }
    let (x, y) = side_local_position(
        MapVector {
            x: i32::try_from(position.x / FIXED_ONE_RAW).map_err(|_| "contraption x overflow")?,
            y: i32::try_from(position.z / FIXED_ONE_RAW).map_err(|_| "contraption y overflow")?,
        },
        team,
    )?;
    Ok(ContraptionPlacement {
        type_name: type_name.into(),
        index,
        position: Position { x, y },
    })
}

/// Canonicalize the temporary shield namespace once, before resolving S(1)
/// references. Retain first-tick-removed shields so E(1) can still name them.
#[allow(clippy::too_many_lines)]
fn finalize_initial_shield_ids(
    capture: &mut CaptureState,
    current: &[RawShield],
) -> Result<(), String> {
    if capture.shield_ids_finalized {
        return Ok(());
    }
    let mut candidates = capture
        .shield_last_states
        .iter()
        .map(|(&pointer, state)| (pointer, (state.clone(), false)))
        .collect::<BTreeMap<_, _>>();
    let mut seen = BTreeSet::new();
    let mut active_orders = BTreeSet::new();
    for raw in current {
        if !seen.insert(raw.pointer) || capture.retired_shield_pointers.contains(&raw.pointer) {
            return Err("duplicate or retired shield while finalizing initial identities".into());
        }
        let mut state = raw.state.clone();
        if state.active != state.active_order.is_some() {
            return Err("initial shield active flag and order disagree".into());
        }
        if let Some(order) = state.active_order
            && !active_orders.insert((state.team_id, order))
        {
            return Err("duplicate initial shield active order within a team".into());
        }
        state.owner = if raw.owner == 0 {
            None
        } else {
            Some(
                object_ref_from_pointer(raw.owner, capture)
                    .ok_or_else(|| "initial shield owner has no MCFR identity".to_owned())?,
            )
        };
        candidates.insert(raw.pointer, (state, true));
    }
    let mut ordered = candidates
        .iter()
        .map(|(&pointer, (state, present))| {
            let category = match (present, state.active) {
                (false, _) => 2_u8,
                (true, true) => 0,
                (true, false) => 1,
            };
            let key = (
                !*present,
                state.team_id,
                category,
                if category == 0 {
                    state.active_order.unwrap_or_default()
                } else {
                    0
                },
                state.source_kind as u8,
                state.owner,
                [state.position.x, state.position.y, state.position.z],
                state.radius,
                state.round_policy as u8,
                state.energy.maximum,
                state.energy.current,
            );
            (key, pointer)
        })
        .collect::<Vec<_>>();
    ordered.sort_by_key(|(key, _)| *key);
    if ordered.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err("initial inactive/removed shield identities are indistinguishable".into());
    }
    let mut next_id = 1;
    let mut ids = BTreeMap::new();
    for (_, pointer) in ordered {
        ids.insert(pointer, allocate(&mut next_id, "shield")?);
    }
    let remap = capture
        .shield_ids
        .iter()
        .map(|(pointer, &old)| {
            ids.get(pointer)
                .copied()
                .map(|new| (old, new))
                .ok_or_else(|| "temporary shield identity has no captured state".to_owned())
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    let map_id = |old: u64| {
        remap
            .get(&old)
            .copied()
            .ok_or_else(|| format!("unresolved temporary shield ID {old}"))
    };
    let map_ref = |mut reference: ObjectRef| -> Result<ObjectRef, String> {
        if reference.kind == ObjectKind::Shield {
            reference.id = map_id(reference.id)?;
        }
        Ok(reference)
    };
    for state in capture.shield_last_states.values_mut() {
        state.shield_id = map_id(state.shield_id)?;
        state.owner = state.owner.map(map_ref).transpose()?;
    }
    capture.object_teams = std::mem::take(&mut capture.object_teams)
        .into_iter()
        .map(|(reference, team)| Ok((map_ref(reference)?, team)))
        .collect::<Result<_, String>>()?;
    capture.last_damage_sources = std::mem::take(&mut capture.last_damage_sources)
        .into_iter()
        .map(|(reference, mut attribution)| {
            attribution.source = attribution
                .source
                .map(|cause| cause.remap(map_ref))
                .transpose()?;
            Ok((map_ref(reference)?, attribution))
        })
        .collect::<Result<_, String>>()?;
    capture.emitted_deaths = std::mem::take(&mut capture.emitted_deaths)
        .into_iter()
        .map(map_ref)
        .collect::<Result<_, _>>()?;
    for reference in capture.pending_projectile_absorptions.values_mut() {
        *reference = map_ref(*reference)?;
    }
    for trace in &mut capture.traces {
        match trace {
            NativeTrace::Damage { source, target, .. } => {
                *source = source.map(|cause| cause.remap(map_ref)).transpose()?;
                *target = map_ref(*target)?;
            }
            NativeTrace::ProjectileRemoved { absorbed_by, .. } => {
                *absorbed_by = absorbed_by.map(map_ref).transpose()?;
            }
            NativeTrace::DamageUnresolved { source, .. }
            | NativeTrace::UnitDied { source, .. }
            | NativeTrace::UnitDiedUnresolved { source, .. } => {
                *source = source.map(|cause| cause.remap(map_ref)).transpose()?;
            }
            NativeTrace::ShieldCreated { shield_id, .. }
            | NativeTrace::ShieldDestroyed { shield_id, .. } => *shield_id = map_id(*shield_id)?,
            NativeTrace::ProjectileReleased { .. }
            | NativeTrace::BattleSkillResolved { .. }
            | NativeTrace::UnitTeamChanged { .. }
            | NativeTrace::BuildingDestroyed { .. }
            | NativeTrace::TerrainCreated { .. }
            | NativeTrace::TerrainRemoved { .. }
            | NativeTrace::UnitCreated { .. }
            | NativeTrace::Healing { .. }
            | NativeTrace::BuffApplied { .. }
            | NativeTrace::BuffRemoved { .. } => {}
        }
    }
    capture.shield_ids = ids;
    capture.next_shield_id = next_id;
    capture.shield_ids_finalized = true;
    Ok(())
}

fn read_native_battle_skills(
    api: Api,
    controller: *mut Object,
    team: usize,
) -> Result<Vec<(usize, u32, BattleSkillRelease)>, String> {
    let manager = invoke_object(api, controller, "GetCommanderSkillManager")?;
    let skills = invoke_object(api, manager, "GetCommanderSkills")?;
    // A side may hold one skill twice and release both, so the panel's order,
    // not the skill's ID, tells two releases apart.
    let mut result = Vec::new();
    for index in 0..list_count(api, skills, 10_000)? {
        let skill = list_item(api, skills, index)?;
        if !invoke_value::<bool>(api, skill, "get_IsActive")? {
            continue;
        }
        let id = invoke_value::<i32>(api, skill, "GetID")?;
        let mut release_data: *mut Object = ptr::null_mut();
        let found = api
            .invoke_value::<bool>(
                manager,
                "TryGetReleaseCommanderSkillData",
                &mut [object_argument(skill), argument(&mut release_data)],
            )
            .map_err(|error| error.to_string())?;
        if !found || release_data.is_null() {
            continue;
        }
        let type_name = battle_skill_type_from_id(id)
            .ok_or_else(|| format!("unknown released commander skill ID {id}"))?;
        let release_skill = api
            .invoke(
                release_data,
                "GameRiver.Fight.IReleaseCommanderSkillInfo.GetSkill",
                &mut [],
            )
            .map_err(|error| error.to_string())?;
        if release_skill != skill {
            return Err(format!(
                "commander skill {id} release data points to another skill"
            ));
        }
        let positions = api
            .invoke(
                release_data,
                "GameRiver.Fight.IReleaseCommanderSkillInfo.GetPositions",
                &mut [],
            )
            .map_err(|error| error.to_string())?;
        let count = list_count(api, positions, 64)?;
        if count == 0 {
            return Err(format!("commander skill {id} has no release position"));
        }
        let mut local_positions = Vec::with_capacity(
            usize::try_from(count).map_err(|_| "negative skill position count".to_owned())?,
        );
        for mut position_index in 0..count {
            let position = api
                .invoke_value::<MapVector>(
                    positions,
                    "get_Item",
                    &mut [argument(&mut position_index)],
                )
                .map_err(|error| error.to_string())?;
            let (x, y) = side_local_position(position, team)?;
            local_positions.push(Position { x, y });
        }
        result.push((
            skill as usize,
            u32::try_from(id).map_err(|_| "negative skill ID")?,
            BattleSkillRelease {
                type_name,
                positions: local_positions,
            },
        ));
    }
    Ok(result)
}

fn side_local_position(position: MapVector, team: usize) -> Result<(i32, i32), String> {
    if team == 0 {
        return Ok((position.x, position.y));
    }
    Ok((
        position
            .x
            .checked_neg()
            .ok_or_else(|| "red layout x coordinate cannot be negated".to_owned())?,
        position
            .y
            .checked_neg()
            .ok_or_else(|| "red layout y coordinate cannot be negated".to_owned())?,
    ))
}

/// The shields that joined and left the collection since the last snapshot,
/// as `shield_created` and `shield_destroyed` traces.
fn trace_shield_membership(
    capture: &mut CaptureState,
    current: &BTreeSet<usize>,
) -> Result<(), String> {
    // The pointer sets order by address, which is the allocator's and not
    // the game's; the events go in identity order, which is the order the
    // snapshot read the shields in, team by team.
    let mut created = Vec::new();
    for pointer in current.difference(&capture.live_shield_pointers) {
        let state = capture
            .shield_last_states
            .get(pointer)
            .ok_or_else(|| "new shield is missing its captured state".to_owned())?;
        created.push((
            state.shield_id,
            NativeTrace::ShieldCreated {
                shield_id: state.shield_id,
                team_id: state.team_id,
                source_kind: state.source_kind,
                position: state.position,
            },
        ));
    }
    let mut destroyed = Vec::new();
    // Boundary-visible objects keep their existing numbering. Append shields
    // born and destroyed between boundaries in native creation order, never
    // pointer order, so damage and absorption references can resolve them.
    for birth in std::mem::take(&mut capture.shield_births) {
        if current.contains(&birth.pointer) || capture.live_shield_pointers.contains(&birth.pointer)
        {
            continue;
        }
        let Some(position) = birth.destroyed_position else {
            return Err("new shield is absent without a destruction entry".into());
        };
        let reason = capture
            .shield_removal_reasons
            .remove(&birth.pointer)
            .ok_or("fleeting shield has no destruction reason")?;
        let shield_id = allocate(&mut capture.next_shield_id, "shield")?;
        capture.shield_ids.insert(birth.pointer, shield_id);
        capture
            .object_teams
            .insert(ObjectRef::new(ObjectKind::Shield, shield_id), birth.team_id);
        capture.retired_shield_pointers.insert(birth.pointer);
        created.push((
            shield_id,
            NativeTrace::ShieldCreated {
                shield_id,
                team_id: birth.team_id,
                source_kind: birth.source_kind,
                position: birth.position,
            },
        ));
        destroyed.push((
            shield_id,
            NativeTrace::ShieldDestroyed {
                shield_id,
                position,
                reason,
            },
        ));
    }
    for pointer in capture.live_shield_pointers.difference(current) {
        let state = capture
            .shield_last_states
            .get(pointer)
            .ok_or_else(|| "destroyed shield is missing its last state".to_owned())?;
        destroyed.push((
            state.shield_id,
            NativeTrace::ShieldDestroyed {
                shield_id: state.shield_id,
                position: state.position,
                reason: capture
                    .shield_removal_reasons
                    .remove(pointer)
                    .unwrap_or(ShieldDestroyedReason::Unknown),
            },
        ));
        capture.retired_shield_pointers.insert(*pointer);
    }
    created.sort_by_key(|(id, _)| *id);
    destroyed.sort_by_key(|(id, _)| *id);
    capture
        .traces
        .extend(created.into_iter().chain(destroyed).map(|(_, trace)| trace));
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn snapshot(
    runtime: &Runtime,
    capture: &mut CaptureState,
    initial: bool,
) -> Result<CapturedSnapshot, String> {
    let fight = runtime.current_fight();
    if fight.is_null() {
        return Err("fight controller disappeared during capture".into());
    }
    let tick_before = runtime
        .api
        .invoke_value::<i32>(fight, "get_Tick", &mut [])
        .map_err(|error| error.to_string())?;
    let native_tick = u64::try_from(tick_before)
        .map_err(|_| format!("negative native logic tick {tick_before}"))?;
    let teams = runtime
        .api
        .invoke(fight, "GetTeamControllers", &mut [])
        .map_err(|error| error.to_string())?;
    let team_count = list_count(runtime.api, teams, 32)?;
    let modules = runtime
        .api
        .invoke(fight, "GetModules", &mut [])
        .map_err(|error| error.to_string())?;
    let shield_system = find_module(
        runtime.api,
        modules,
        capture.metadata.advanced_energy_shield_system_class,
        "AdvancedEnergyShieldSystem",
    )?;
    let range_item_system = find_module(
        runtime.api,
        modules,
        capture.metadata.range_item_system_class,
        "RangeItemSystem",
    )?;
    let mut siege_elapsed = siege::read(runtime.api, modules, &capture.metadata.siege)?;
    let mut raw_units = Vec::new();
    let mut raw_buildings = Vec::new();
    let mut raw_shields = Vec::new();
    let mut raw_building_teams = BTreeMap::new();
    // A controlled owner's creator remains registered with its original side.
    // Collect by owner pointer across both managers before reading live units.
    let mut production_lines = BTreeMap::new();
    for team_offset in 0..team_count {
        let controller = list_item(runtime.api, teams, team_offset)?;
        for (owner, lines) in
            production::read(runtime.api, controller, &capture.metadata.production)?
        {
            if production_lines.insert(owner, lines).is_some() {
                return Err("a production owner is registered with two side managers".into());
            }
        }
    }
    for team_offset in 0..team_count {
        let controller = list_item(runtime.api, teams, team_offset)?;
        let team_index = runtime
            .api
            .invoke_value::<i32>(controller, "GetTeamIndex", &mut [])
            .map_err(|error| error.to_string())?;
        let team_id = u32::try_from(team_index)
            .map_err(|_| format!("invalid native team index {team_index}"))?;
        let team = runtime
            .api
            .invoke(controller, "GetTeam", &mut [])
            .map_err(|error| error.to_string())?;
        let units = runtime
            .api
            .invoke(team, "GetMeches", &mut [])
            .map_err(|error| error.to_string())?;
        for index in 0..list_count(runtime.api, units, 100_000)? {
            let unit = list_item(runtime.api, units, index)?;
            if !invoke_value::<bool>(runtime.api, unit, "IsAlive")? {
                continue;
            }
            let mut raw = read_unit(
                runtime.api,
                unit,
                team_id,
                &capture.metadata,
                capture.instruments,
            )?;
            raw.state.production_lines = production_lines
                .remove(&(unit as usize))
                .unwrap_or_default();
            raw_units.push(raw);
        }
        let towers = invoke_object(runtime.api, team, "GetTowers")?;
        let team_buildings: *mut Object = runtime
            .api
            .field_value(
                team,
                capture.metadata.fight_team_buildings as *mut FieldInfo,
            )
            .map_err(|error| error.to_string())?;
        let constructions: *mut Object = runtime
            .api
            .field_value(
                team,
                capture.metadata.fight_team_constructions as *mut FieldInfo,
            )
            .map_err(|error| error.to_string())?;
        for list in [towers, team_buildings, constructions] {
            for index in 0..list_count(runtime.api, list, 100_000)? {
                let building = list_item(runtime.api, list, index)?;
                if !invoke_value::<bool>(runtime.api, building, "IsAlive")? {
                    continue;
                }
                let pointer = building as usize;
                if let Some(existing_team) = raw_building_teams.insert(pointer, team_id) {
                    if existing_team != team_id {
                        return Err(format!(
                            "FightCrystal at 0x{pointer:x} belongs to conflicting teams"
                        ));
                    }
                    continue;
                }
                raw_buildings.push(read_building(
                    runtime.api,
                    building,
                    team_id,
                    &capture.metadata,
                )?);
            }
        }
        raw_shields.extend(read_team_shields(
            runtime.api,
            shield_system,
            invoke_object(runtime.api, team, "GetFightGroup")
                .map_err(|error| format!("FightTeam.GetFightGroup: {error}"))?,
            controller,
            team_id,
            &capture.metadata,
        )?);
    }
    provenance::order_units(capture, &mut raw_units, initial)?;
    let mut units = Vec::with_capacity(raw_units.len());
    let mut raw_mech_lock_targets = Vec::with_capacity(raw_units.len());
    let mut raw_buff_sources = Vec::with_capacity(raw_units.len());
    let mut raw_skill_targets = Vec::new();
    let mut raw_target_refs = Vec::new();
    let mut unit_pose = capture.instruments.unit_pose.then(Vec::new);
    for mut unit in raw_units {
        let unit_id = match capture.unit_ids.get(&unit.pointer) {
            Some(id) => *id,
            None => allocate(&mut capture.next_unit_id, "unit")?,
        };
        capture.unit_ids.entry(unit.pointer).or_insert(unit_id);
        // A Phoenix rises from its death and can die again, so a unit standing
        // alive after its death may emit another.
        if unit.state.active {
            capture
                .emitted_deaths
                .remove(&ObjectRef::new(ObjectKind::Unit, unit_id));
        }
        let original_team_id = *capture
            .original_unit_teams
            .entry(unit.pointer)
            .or_insert(unit.state.team_id);
        let formation_id = if initial {
            if unit.formation == 0 {
                return Err("deployment unit has no MechTeam".into());
            }
            let id = match capture.formation_ids.get(&unit.formation) {
                Some(id) => *id,
                None => allocate(&mut capture.next_formation_id, "formation")?,
            };
            capture.formation_ids.insert(unit.formation, id);
            capture.formation_teams.insert(id, original_team_id);
            Some(id)
        } else {
            capture
                .formation_ids
                .get(&unit.formation)
                .copied()
                .filter(|_| unit.state.team_id == original_team_id)
        };
        unit.state.siege_elapsed = siege_elapsed.remove(&unit.pointer);
        unit.state.unit_id = unit_id;
        unit.state.original_team_id = original_team_id;
        capture.object_teams.insert(
            ObjectRef::new(ObjectKind::Unit, unit_id),
            unit.state.team_id,
        );
        unit.state.formation_id = formation_id;
        raw_mech_lock_targets.push((units.len(), unit.mech_lock_target));
        raw_buff_sources.push((units.len(), unit.buff_sources));
        raw_skill_targets.extend(
            unit.skill_targets
                .into_iter()
                .map(|(skill_index, lock, attack)| (units.len(), skill_index, lock, attack)),
        );
        if let Some(target_refs) = unit.target_refs {
            raw_target_refs.push((unit_id, target_refs));
        }
        if let Some(rows) = &mut unit_pose {
            rows.extend(unit.poses.into_iter().map(|mut pose| {
                pose.unit = ObjectRef::new(ObjectKind::Unit, unit_id);
                pose
            }));
        }
        units.push(unit.state);
    }
    if !siege_elapsed.is_empty() {
        return Err("an active Field Entrenchment owner has no unit snapshot".into());
    }
    if !initial {
        provenance::births(capture)?;
    }

    sort_buildings(&mut raw_buildings)?;
    let mut buildings = Vec::with_capacity(raw_buildings.len());
    let mut raw_building_locks = Vec::new();
    for mut building in raw_buildings {
        let id = match capture.building_ids.get(&building.pointer) {
            Some(id) => *id,
            None => allocate(&mut capture.next_building_id, "building")?,
        };
        capture.building_ids.entry(building.pointer).or_insert(id);
        building.state.building_id = id;
        capture.object_teams.insert(
            ObjectRef::new(ObjectKind::Building, id),
            building.state.team_id,
        );
        if building.skill_lock != 0 {
            raw_building_locks.push((buildings.len(), building.skill_lock));
        }
        buildings.push(building.state);
    }
    // Earlier snapshots establish temporary identities for native event hooks.
    // Finalize only on the first advancing combat snapshot, not deployment or
    // a zero/backwards clock transition. All reference resolution below then
    // uses the final IDs, including projectiles and instrumentation.
    if !initial
        && !capture.shield_ids_finalized
        && capture
            .last_native_tick
            .is_some_and(|previous| native_tick > previous)
        && (capture.entered_fighting || invoke_value::<bool>(runtime.api, fight, "IsFighting")?)
    {
        finalize_initial_shield_ids(capture, &raw_shields)?;
    }
    let mut shields = Vec::with_capacity(raw_shields.len());
    let mut current_shield_pointers = BTreeSet::new();
    for mut shield in raw_shields {
        if !current_shield_pointers.insert(shield.pointer) {
            return Err(format!(
                "FightEnergyShield at 0x{:x} appears more than once",
                shield.pointer
            ));
        }
        // As with a terrain, a pointer that has left the board and comes back
        // is a new shield.
        let reused = capture.retired_shield_pointers.remove(&shield.pointer);
        let id = match capture.shield_ids.get(&shield.pointer) {
            Some(id) if !reused => *id,
            _ => allocate(&mut capture.next_shield_id, "shield")?,
        };
        capture.shield_ids.insert(shield.pointer, id);
        shield.state.shield_id = id;
        if let Some(tick) = capture.provenance.exit_recovery.remove(&shield.pointer) {
            let controller = shield
                .state
                .controller
                .as_mut()
                .ok_or("recovering shield has no controller")?;
            controller.recover_due_tick = Some(tick);
        }
        shield.state.owner = resolve_target_ref(
            runtime.api,
            shield.owner,
            "FightEnergyShield.owner",
            capture,
        )?;
        let reference = ObjectRef::new(ObjectKind::Shield, id);
        capture.object_teams.insert(reference, shield.state.team_id);
        capture
            .shield_last_states
            .insert(shield.pointer, shield.state.clone());
        shields.push(shield.state);
    }
    if !initial {
        trace_shield_membership(capture, &current_shield_pointers)?;
        if capture.shield_ids_finalized {
            provenance::shields(capture)?;
        }
    }
    // Membership traces have consumed reasons for boundary-visible and
    // fleeting shields alike; none carries into the next tick.
    capture.shield_removal_reasons.clear();
    capture.live_shield_pointers = current_shield_pointers;
    let terrains = read_terrains(runtime.api, range_item_system, capture, initial)
        .map_err(|error| format!("dynamic terrain snapshot failed: {error}"))?;
    let rebirths = read_rebirths(runtime, capture)?;
    for (unit, control) in read_control(runtime, capture)? {
        units
            .iter_mut()
            .find(|state| state.unit_id == unit.id)
            .ok_or("a unit being turned is not live")?
            .control = Some(control);
    }
    for (unit_index, target_pointer) in raw_mech_lock_targets {
        units[unit_index].mech_lock_target =
            resolve_target_ref(runtime.api, target_pointer, "FightMech.lockTarget", capture)?;
    }
    for (unit_index, sources) in raw_buff_sources {
        for (buff, source) in units[unit_index].buffs.iter_mut().zip(sources) {
            buff.source = resolve_target_ref(runtime.api, source, "Buff.source", capture)?;
        }
    }
    for (building_index, lock) in raw_building_locks {
        let lock_target = resolve_target_ref(runtime.api, lock, "FightSkill.lockTarget", capture)?;
        buildings[building_index]
            .skill
            .as_mut()
            .expect("a lock is kept for a building with a skill only")
            .lock_target = lock_target;
    }
    for (unit_index, skill_index, lock, attack) in raw_skill_targets {
        let lock_target = resolve_target_ref(runtime.api, lock, "FightSkill.lockTarget", capture)?;
        let attack_target =
            resolve_target_ref(runtime.api, attack, "FightSkill.attackTarget", capture)?;
        let skill = units[unit_index].skills[skill_index]
            .enabled
            .as_mut()
            .expect("targets are kept for enabled skills only");
        skill.lock_target = lock_target;
        skill.attack_target = attack_target;
    }
    let target_refs = if capture.instruments.target_refs {
        let mut rows = Vec::with_capacity(raw_target_refs.len());
        for (unit_id, refs) in raw_target_refs {
            rows.push(TargetRefs {
                unit: ObjectRef::new(ObjectKind::Unit, unit_id),
                mech_lock_target: resolve_target_ref(
                    runtime.api,
                    refs.mech_lock_target,
                    "FightMech.lockTarget",
                    capture,
                )?,
                normal_skill_fields_available: refs.normal_skill_fields_available,
                skill_lock_target: resolve_target_ref(
                    runtime.api,
                    refs.skill_lock_target,
                    "FightSkill.lockTarget",
                    capture,
                )?,
                skill_attack_target: resolve_target_ref(
                    runtime.api,
                    refs.skill_attack_target,
                    "FightSkill.attackTarget",
                    capture,
                )?,
                skill_state: refs.skill_state,
                skill_attack_phase: refs.skill_attack_phase.map(str::to_owned),
                skill_is_idle: refs.skill_is_idle,
            });
        }
        Some(rows)
    } else {
        None
    };
    let (target_search, target_candidate) = selector::drain(capture);
    let RvoRows {
        solve: rvo_solve,
        neighbour: rvo_neighbour,
        vo: rvo_vo,
    } = rvo::drain(runtime.api, capture)?;
    let instrument = InstrumentRows {
        target_refs,
        skill_attackable_checker: if capture.instruments.skill_attackable_checker {
            Some(drain_skill_attackable_checker_calls(
                runtime.api,
                native_tick,
                capture,
            )?)
        } else {
            None
        },
        target_search,
        target_candidate,
        rvo_solve,
        rvo_neighbour,
        rvo_vo,
        unit_pose,
        projectile_reach: capture
            .instruments
            .projectile_reach
            .then(|| std::mem::take(&mut capture.projectile_reaches)),
        exp_range: capture
            .instruments
            .exp_range
            .then(|| std::mem::take(&mut capture.exp_ranges)),
    };
    let projectiles = read_projectiles(runtime, capture)?;
    let pending = capture.pending_projectile_absorptions.len()
        + capture.pending_projectile_absorption_pointers.len();
    if pending != 0 {
        return Err(format!(
            "{pending} projectile shield absorptions were not followed by projectile removal"
        ));
    }
    let tick_after = runtime
        .api
        .invoke_value::<i32>(fight, "get_Tick", &mut [])
        .map_err(|error| error.to_string())?;
    if tick_before != tick_after {
        return Err(format!(
            "logic tick changed during snapshot ({tick_before} -> {tick_after})"
        ));
    }
    let statistics = statistics::read(
        runtime.api,
        fight,
        capture
            .metadata
            .statistics
            .as_ref()
            .ok_or("statistics metadata is unavailable")?,
        capture,
    )
    .map_err(|error| format!("battle statistics: {error}"))?;
    let formations = statistics::read_formations(
        runtime.api,
        capture
            .metadata
            .statistics
            .as_ref()
            .ok_or("statistics metadata is unavailable")?,
        capture,
    )
    .map_err(|error| format!("formation experience: {error}"))?;
    Ok(CapturedSnapshot {
        native_tick,
        world: WorldSnapshot {
            live_units: units,
            rebirths,
            projectiles,
            buildings,
            shields,
            terrains,
            statistics,
            formations,
        },
        instrument,
    })
}

#[allow(clippy::too_many_lines)]
fn read_terrains(
    api: Api,
    system: *mut Object,
    capture: &mut CaptureState,
    initial: bool,
) -> Result<Vec<TerrainState>, String> {
    let mut terrains = Vec::new();
    let mut current_pointers = BTreeSet::new();
    for type_tag in 0_i32..=5 {
        let mut type_argument = type_tag;
        let controller = api
            .invoke(
                system,
                "GetRangeItemController",
                &mut [argument(&mut type_argument)],
            )
            .map_err(|error| {
                format!("RangeItemSystem.GetRangeItemController({type_tag}) failed: {error}")
            })?;
        if controller.is_null() {
            continue;
        }
        let controller_type = decode_terrain_type(type_tag)?;
        let native_type = invoke_value::<i32>(api, controller, "GetRangeItemType")
            .map_err(|error| format!("terrain controller {type_tag} GetRangeItemType: {error}"))?;
        if native_type != type_tag {
            return Err(format!(
                "RangeItemController type {native_type} disagrees with requested {type_tag}"
            ));
        }
        let applications = read_terrain_applications(api, controller, capture)
            .map_err(|error| format!("terrain controller {type_tag} applications: {error}"))?;
        let effect_duration: i32 = api
            .field_value(
                controller,
                capture.metadata.range_item_effect_time_duration as *mut FieldInfo,
            )
            .map_err(|error| {
                format!("terrain controller {type_tag} effectTimeDuration: {error}")
            })?;
        let items = invoke_object(api, controller, "GetItems")
            .map_err(|error| format!("terrain controller {type_tag} GetItems: {error}"))?;
        if items.is_null() {
            continue;
        }
        let item_count = list_count(api, items, 100_000)
            .map_err(|error| format!("terrain controller {type_tag} item count: {error}"))?;
        for index in 0..item_count {
            let item = list_item(api, items, index)
                .map_err(|error| format!("terrain controller {type_tag} item {index}: {error}"))?;
            let pointer = item as usize;
            if !current_pointers.insert(pointer) {
                return Err(format!("RangeItem at 0x{pointer:x} appears more than once"));
            }
            let item_type =
                invoke_value::<i32>(api, item, "GetRangeItemType").map_err(|error| {
                    format!("terrain controller {type_tag} item {index} GetRangeItemType: {error}")
                })?;
            if item_type != type_tag {
                return Err(format!(
                    "RangeItem at 0x{pointer:x} type {item_type} disagrees with controller {type_tag}"
                ));
            }
            let id = if initial {
                let id = allocate(&mut capture.next_terrain_id, "terrain")?;
                capture.terrain_ids.insert(pointer, id);
                id
            } else {
                if !capture.live_terrain_pointers.contains(&pointer) {
                    return Err(format!(
                        "live RangeItem at 0x{pointer:x} missed OnAddRangeItem"
                    ));
                }
                *capture
                    .terrain_ids
                    .get(&pointer)
                    .ok_or_else(|| format!("live RangeItem at 0x{pointer:x} has no terrain ID"))?
            };
            let team_controller = api
                .invoke(item, "GetTeamController", &mut [])
                .map_err(|error| format!("terrain {id} item {index} GetTeamController: {error}"))?;
            let team_id = if team_controller.is_null() {
                None
            } else {
                let native = invoke_value::<i32>(api, team_controller, "GetTeamIndex")
                    .map_err(|error| format!("terrain {id} GetTeamIndex: {error}"))?;
                Some(
                    u32::try_from(native)
                        .map_err(|_| format!("invalid terrain team index {native}"))?,
                )
            };
            let position = vec3(
                invoke_value::<FixedVec3>(api, item, "GetPosition")
                    .map_err(|error| format!("terrain {id} GetPosition: {error}"))?,
            );
            let radius = invoke_value::<FixedPoint>(api, item, "GetRange")
                .map_err(|error| format!("terrain {id} GetRange: {error}"))?
                .raw;
            let grid = if invoke_value::<bool>(api, item, "IsGridMode")
                .map_err(|error| format!("terrain {id} IsGridMode: {error}"))?
            {
                Some(
                    read_terrain_grid(api, item, &capture.metadata)
                        .map_err(|error| format!("terrain {id} grid: {error}"))?,
                )
            } else {
                None
            };
            let round = invoke_value::<i32>(api, item, "get_Round")
                .map_err(|error| format!("terrain {id} get_Round: {error}"))?;
            let duration = invoke_value::<i32>(api, item, "GetDuration")
                .map_err(|error| format!("terrain {id} GetDuration: {error}"))?;
            let remaining_rounds = if duration > 1 {
                Some(
                    u32::try_from(
                        duration
                            .checked_sub(round)
                            .ok_or_else(|| format!("terrain {id} round subtraction overflow"))?,
                    )
                    .map_err(|_| {
                        format!("terrain {id} has round {round} beyond duration {duration}")
                    })?,
                )
            } else {
                None
            };
            let logic_lifetime = read_terrain_lifetime(api, item, capture)
                .map_err(|error| format!("terrain {id} lifetime: {error}"))?;
            let mut item_applications = applications
                .get(&pointer)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|application| {
                    let unit_id = capture
                        .unit_ids
                        .get(&application.unit_pointer)
                        .copied()
                        .ok_or_else(|| {
                            format!(
                                "terrain {id} affectedUnits references unknown FightMech 0x{:x}",
                                application.unit_pointer
                            )
                        })?;
                    Ok(TerrainApplicationState {
                        unit_id,
                        periodic_clock: (effect_duration > 0).then_some(TerrainEffectClock {
                            elapsed: application.elapsed,
                            duration: effect_duration,
                        }),
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            item_applications.sort_by_key(|application| application.unit_id);
            let state = TerrainState {
                terrain_id: id,
                team_id,
                terrain_type: controller_type,
                position,
                radius,
                grid,
                remaining_rounds,
                logic_lifetime,
                applications: item_applications,
            };
            let reference = ObjectRef::new(ObjectKind::Terrain, id);
            if let Some(team_id) = team_id {
                capture.object_teams.insert(reference, team_id);
            }
            if initial {
                capture.terrain_last_states.insert(pointer, state.clone());
            }
            terrains.push(state);
        }
    }
    let births = record_terrain_lifecycle(capture, current_pointers, initial)?;
    terrains.sort_by_key(|terrain| terrain.terrain_id);
    if !initial {
        provenance::terrains(capture, &births)?;
    }
    Ok(terrains)
}

// Creation and removal hooks capture every terrain in native creation order,
// including terrains removed within the same tick. Emit creations then
// removals, each sorted by stable terrain ID.
fn record_terrain_lifecycle(
    capture: &mut CaptureState,
    current_pointers: BTreeSet<usize>,
    initial: bool,
) -> Result<Vec<TerrainBirth>, String> {
    if initial {
        capture.live_terrain_pointers = current_pointers;
        Ok(Vec::new())
    } else {
        if current_pointers != capture.live_terrain_pointers {
            return Err(format!(
                "live RangeItem set ({}) disagrees with OnAddRangeItem / RangeItem.Remove tracking ({})",
                current_pointers.len(),
                capture.live_terrain_pointers.len(),
            ));
        }
        let mut births = std::mem::take(&mut capture.terrain_births);
        let mut removals = std::mem::take(&mut capture.terrain_removals);
        births.sort_by_key(|birth| birth.terrain_id);
        removals.sort_by_key(|removal| removal.terrain_id);
        for birth in &births {
            capture.traces.push(NativeTrace::TerrainCreated {
                terrain_id: birth.terrain_id,
                team_id: birth.team_id,
                terrain_type: birth.terrain_type,
                position: birth.position,
                radius: birth.radius,
            });
        }
        for removal in removals {
            capture.traces.push(NativeTrace::TerrainRemoved {
                terrain_id: removal.terrain_id,
                position: removal.position,
                reason: removal.reason,
            });
        }
        Ok(births)
    }
}

fn read_terrain_applications(
    api: Api,
    controller: *mut Object,
    capture: &CaptureState,
) -> Result<BTreeMap<usize, Vec<RawTerrainApplication>>, String> {
    let affected: *mut Object = api
        .field_value(
            controller,
            capture.metadata.range_item_affected_units as *mut FieldInfo,
        )
        .map_err(|error| error.to_string())?;
    let times: *mut Object = api
        .field_value(
            controller,
            capture.metadata.range_item_affected_unit_times as *mut FieldInfo,
        )
        .map_err(|error| error.to_string())?;
    let count = invoke_value::<i32>(api, affected, "get_Count")?;
    let time_count = list_count(api, times, 100_000)?;
    if count != time_count {
        return Err(format!(
            "RangeItemController affectedUnits count {count} disagrees with affectedUnitTimes {time_count}"
        ));
    }
    let mut result = BTreeMap::<usize, Vec<RawTerrainApplication>>::new();
    for index in 0..count {
        let mut key_index = index;
        let unit = api
            .invoke(affected, "GetKeyByIndex", &mut [argument(&mut key_index)])
            .map_err(|error| error.to_string())?;
        let mut value_index = index;
        let terrain = api
            .invoke(
                affected,
                "GetValueByIndex",
                &mut [argument(&mut value_index)],
            )
            .map_err(|error| error.to_string())?;
        if unit.is_null() || terrain.is_null() {
            return Err("RangeItemController affectedUnits contains null".into());
        }
        let elapsed = list_i32_item(api, times, index)?;
        result
            .entry(terrain as usize)
            .or_default()
            .push(RawTerrainApplication {
                unit_pointer: unit as usize,
                elapsed,
            });
    }
    Ok(result)
}

fn read_terrain_grid(
    api: Api,
    item: *mut Object,
    metadata: &Metadata,
) -> Result<TerrainGridState, String> {
    let grid = invoke_object(api, item, "GetGridBlock")?;
    let origin_x: FixedPoint = api
        .field_value(grid, metadata.grid_position_x as *mut FieldInfo)
        .map_err(|error| error.to_string())?;
    let origin_y: FixedPoint = api
        .field_value(grid, metadata.grid_position_y as *mut FieldInfo)
        .map_err(|error| error.to_string())?;
    let size: UnityVec2Int = api
        .field_value(grid, metadata.grid_size as *mut FieldInfo)
        .map_err(|error| error.to_string())?;
    let size_x =
        u32::try_from(size.x).map_err(|_| format!("invalid terrain grid width {}", size.x))?;
    let size_y =
        u32::try_from(size.y).map_err(|_| format!("invalid terrain grid height {}", size.y))?;
    if !(1..=32).contains(&size_x) || !(1..=32).contains(&size_y) {
        return Err(format!("terrain grid size {size_x}x{size_y} exceeds 32x32"));
    }
    let rows_array: *mut Object = api
        .field_value(grid, metadata.grid_rows as *mut FieldInfo)
        .map_err(|error| error.to_string())?;
    let columns = api
        .value_array::<u32>(rows_array, 32)
        .map_err(|error| error.to_string())?;
    let rows = terrain_grid_rows_from_native_columns(&columns, size_x, size_y)?;
    Ok(TerrainGridState {
        origin_x: origin_x.raw,
        origin_y: origin_y.raw,
        size_x,
        size_y,
        rows,
    })
}

pub(crate) fn terrain_grid_rows_from_native_columns(
    columns: &[u32],
    size_x: u32,
    size_y: u32,
) -> Result<Vec<u32>, String> {
    let column_count =
        usize::try_from(size_x).map_err(|_| "grid width exceeds usize".to_owned())?;
    if columns.len() < column_count {
        return Err(format!(
            "terrain grid has {} columns, expected at least {column_count}",
            columns.len()
        ));
    }
    let valid_y_mask = if size_y == 32 {
        u32::MAX
    } else {
        u32::MAX << (32 - size_y)
    };
    if columns[..column_count]
        .iter()
        .any(|column| column & !valid_y_mask != 0)
    {
        return Err("terrain grid column uses bits outside size_y".into());
    }
    let row_count = usize::try_from(size_y).map_err(|_| "grid height exceeds usize".to_owned())?;
    let mut rows = vec![0_u32; row_count];
    for (x, column) in columns[..column_count].iter().copied().enumerate() {
        for (y, row) in rows.iter_mut().enumerate() {
            if column & (1_u32 << (31 - y)) != 0 {
                *row |= 1_u32 << x;
            }
        }
    }
    Ok(rows)
}

fn read_terrain_lifetime(
    api: Api,
    item: *mut Object,
    capture: &CaptureState,
) -> Result<Option<TerrainLogicLifetime>, String> {
    let is_ground_fire = api.object_class(item).map(|class| class as usize)
        == Some(capture.metadata.fight_ground_fire_class);
    let (time_field, life_time_field) = if is_ground_fire {
        (
            capture.metadata.ground_fire_time,
            capture.metadata.ground_fire_life_time,
        )
    } else {
        (
            capture.metadata.range_item_time,
            capture.metadata.range_item_life_time,
        )
    };
    let elapsed: i32 = api
        .field_value(item, time_field as *mut FieldInfo)
        .map_err(|error| error.to_string())?;
    let limit: i32 = api
        .field_value(item, life_time_field as *mut FieldInfo)
        .map_err(|error| error.to_string())?;
    if limit > 0 {
        if elapsed < 0 {
            return Err(format!("terrain lifetime elapsed {elapsed} is negative"));
        }
        Ok(Some(TerrainLogicLifetime { elapsed, limit }))
    } else {
        Ok(None)
    }
}

fn decode_terrain_type(value: i32) -> Result<TerrainType, String> {
    match value {
        0 => Ok(TerrainType::Fire),
        1 => Ok(TerrainType::Oil),
        2 => Ok(TerrainType::Fog),
        3 => Ok(TerrainType::Acid),
        4 => Ok(TerrainType::RecoveryZone),
        5 => Ok(TerrainType::FogSand),
        _ => Err(format!("unknown RangeItemType {value}")),
    }
}

#[allow(clippy::too_many_lines)]
fn read_unit(
    api: Api,
    unit: *mut Object,
    team_id: u32,
    metadata: &Metadata,
    instruments: Instruments,
) -> Result<RawUnit, String> {
    if unit.is_null() {
        return Err("team contains a null unit".into());
    }
    let transform = invoke_object(api, unit, "GetFightTransform")
        .map_err(|error| format!("FightMech.GetFightTransform: {error}"))?;
    let fixed_position = invoke_value::<FixedVec3>(api, transform, "GetPositionInt3D")?;
    let fixed_rotation = invoke_value::<FixedPoint>(api, transform, "GetRotationInt")?;
    let motion = invoke_object(api, unit, "GetMotionController")?;
    let velocity = invoke_value::<FixedVec3>(api, motion, "GetCurrentVelocity")?;
    // `RVOControllerFixed.GetVelocity` builds `(x, 0, z)`; the recording keeps
    // the plane and refuses a build that moves a unit vertically.
    if velocity.y.raw != 0 {
        return Err(format!(
            "a unit's velocity has a vertical part {}",
            velocity.y.raw
        ));
    }
    let active = invoke_value::<bool>(api, unit, "get_IsActive")?;
    let fsm: *mut Object = api
        .field_value(motion, metadata.motion_fsm as *mut FieldInfo)
        .map_err(|error| error.to_string())?;
    let current_motion_state = invoke_object(api, fsm, "GetCurrentState")?;
    let current_motion_class = api
        .object_class(current_motion_state)
        .ok_or_else(|| "native MotionFSM current state has no class".to_owned())?
        as usize;
    let motion_state = if current_motion_class == metadata.motion_idle_state_class {
        MotionState::Idle
    } else if current_motion_class == metadata.motion_move_state_class {
        MotionState::Moving
    } else if current_motion_class == metadata.motion_attack_state_class {
        MotionState::Attacking
    } else if current_motion_class == metadata.motion_stop_state_class {
        MotionState::Stopped
    } else if current_motion_class == metadata.motion_transition_state_class {
        MotionState::Transitioning
    } else {
        return Err("unsupported native MotionFSM current state".into());
    };
    let mut visibility = 0_i32;
    let targetable = api
        .invoke_value::<bool>(unit, "IsValidTarget", &mut [argument(&mut visibility)])
        .map_err(|error| error.to_string())?;
    let visibility = match invoke_value::<i32>(api, unit, "GetVisibility")? {
        0 => Visibility::Normal,
        1 => Visibility::Disappear,
        2 => Visibility::Stealth,
        3 => Visibility::Hide,
        value => return Err(format!("unsupported native visibility {value}")),
    };
    let position = vec3(fixed_position);
    let body_rotation = fixed_rotation.raw;
    // The turret: `FightMech.mechBody`'s `FightTransform`, which a unit
    // without a body does not have.
    let turret = api
        .field_value::<*mut Object>(unit, metadata.fight_mech_body as *mut FieldInfo)
        .map_err(|error| error.to_string())?;
    let turret_transform = if turret.is_null() {
        ptr::null_mut()
    } else {
        api.invoke(turret, "GetFightTransform", &mut [])
            .map_err(|error| error.to_string())?
    };
    let turret_rotation = if turret_transform.is_null() {
        None
    } else {
        Some(invoke_value::<FixedPoint>(api, turret_transform, "GetRotationInt")?.raw)
    };
    let main_skill = invoke_object(api, unit, "GetMainSkill")?;
    let mech_lock_target = api
        .field_value::<*mut Object>(unit, metadata.fight_mech_lock_target as *mut FieldInfo)
        .map_err(|error| error.to_string())? as usize;
    let target_refs = if instruments.target_refs {
        {
            let normal_skill_fields_available = api.class_is_or_inherits(
                api.object_class(main_skill).unwrap_or(ptr::null_mut()),
                metadata
                    .fight_skill_class
                    .expect("profile fields checked at capture start") as *mut _,
            );
            let (skill_lock_target, skill_attack_target) = if normal_skill_fields_available {
                (
                    api.field_value::<*mut Object>(
                        main_skill,
                        metadata
                            .fight_skill_lock_target
                            .expect("profile fields checked at capture start")
                            as *mut FieldInfo,
                    )
                    .map_err(|error| error.to_string())? as usize,
                    api.field_value::<*mut Object>(
                        main_skill,
                        metadata
                            .fight_skill_attack_target
                            .expect("profile fields checked at capture start")
                            as *mut FieldInfo,
                    )
                    .map_err(|error| error.to_string())? as usize,
                )
            } else {
                (0, 0)
            };
            let (skill_state, skill_attack_phase, skill_is_idle) = match metadata.skill_state_fields
            {
                Some(fields) if normal_skill_fields_available => {
                    read_skill_fsm_state(api, main_skill, fields)?
                }
                _ => (None, None, None),
            };
            Some(RawTargetRefs {
                mech_lock_target,
                normal_skill_fields_available,
                skill_lock_target,
                skill_attack_target,
                skill_state,
                skill_attack_phase,
                skill_is_idle,
            })
        }
    } else {
        None
    };
    let poses = if instruments.unit_pose {
        read_unit_pose(api, unit)?
    } else {
        Vec::new()
    };
    let shield = invoke_object(api, unit, "GetEnergyShieldController")?;
    let max_energy = invoke_value::<i32>(api, shield, "GetMaxEnergy")?;
    let personal_shield = PersonalShieldState {
        active: invoke_value::<bool>(api, shield, "IsActive")?,
        enabled: invoke_value::<bool>(api, shield, "IsEnable")?,
        energy: GaugeI32 {
            current: invoke_value::<i32>(api, shield, "GetEnergy")?,
            maximum: max_energy,
        },
    };
    let (buffs, buff_sources) = read_buffs(api, invoke_object(api, unit, "GetBuffManager")?)?
        .into_iter()
        .unzip();
    let (skills, skill_targets) = read_skills(api, metadata, unit).map_err(|error| {
        let unit_type = invoke_value::<i32>(api, unit, "GetMechID").unwrap_or(-1);
        format!("unit type {unit_type}: {error}")
    })?;
    let formation = api
        .invoke(unit, "GetMechTeam", &mut [])
        .map_err(|error| error.to_string())?;
    let unit_type = invoke_value::<i32>(api, unit, "GetMechID")?;
    let life = invoke_value::<i32>(api, unit, "GetLife")?;
    let max_life = invoke_value::<i32>(api, unit, "GetMaxLife")?;
    Ok(RawUnit {
        pointer: unit as usize,
        formation: formation as usize,
        mech_lock_target,
        skill_targets,
        buff_sources,
        state: LiveUnitState {
            unit_id: 0,
            team_id,
            original_team_id: team_id,
            formation_id: None,
            unit_type_id: u32::try_from(unit_type)
                .map_err(|_| format!("invalid unit type {unit_type}"))?,
            domain: if invoke_value::<bool>(api, unit, "IsFly")? {
                Domain::Air
            } else {
                Domain::Ground
            },
            position,
            body_rotation,
            turret_rotation,
            velocity: QPlanar {
                x: velocity.x.raw,
                z: velocity.z.raw,
            },
            motion_state,
            mech_lock_target: None,
            collision_radius: invoke_value::<FixedPoint>(api, unit, "GetRadius")?.raw,
            life: GaugeI32 {
                current: life,
                maximum: max_life,
            },
            active,
            targetable,
            visibility,
            buffs,
            personal_shield,
            move_speed: invoke_value::<FixedPoint>(api, unit, "GetMoveSpeed")?.raw,
            skills,
            control: None,
            production_lines: Vec::new(),
            siege_elapsed: None,
            rebirth_count: u32::try_from(
                api.field_value::<i32>(unit, metadata.rebirth.unit_count as *mut FieldInfo)
                    .map_err(|error| format!("FightMech.rebirthCount: {error}"))?,
            )
            .map_err(|_| "FightMech.rebirthCount is negative")?,
        },
        target_refs,
        poses,
    })
}

/// Each `FightSkill` a unit's `GetSkills()` holds, what each records, and
/// each enabled one's lock and attack target pointers by its index.
type SkillsRead = (Vec<SkillState>, Vec<(usize, usize, usize)>);

fn read_skills(api: Api, metadata: &Metadata, unit: *mut Object) -> Result<SkillsRead, String> {
    let fields = metadata
        .skill_state_fields
        .ok_or("FightSkill's state fields are unresolved")?;
    let fight_skill = metadata
        .fight_skill_class
        .ok_or("FightSkill is unresolved")? as *mut _;
    let lock_field = metadata
        .fight_skill_lock_target
        .ok_or("FightSkill.lockTarget is unresolved")?;
    // A travelling unit does not update (`FightCoreSystem.TeamUpdate`), so its
    // skills do nothing until it arrives: none is read, the extra weapons a
    // deployment action switched off or left on alike.
    let travelling = invoke_value::<bool>(api, unit, "get_IsSuperDeployment")?;
    let all_skills = invoke_object(api, unit, "GetSkills")?;
    let count = list_count(api, all_skills, i32::from(u16::MAX))?;
    let capacity = usize::try_from(count).map_err(|_| "skill count is negative".to_owned())?;
    let mut skills = Vec::with_capacity(capacity);
    let mut targets = Vec::new();
    for slot in 0..count {
        let skill = list_item(api, all_skills, slot)?;
        if skill.is_null()
            || !api
                .object_class(skill)
                .is_some_and(|class| api.class_is_or_inherits(class, fight_skill))
        {
            return Err(format!("GetSkills()[{slot}] is not a FightSkill"));
        }
        let skill_slot = u16::try_from(slot).map_err(|_| "skill slot overflow".to_owned())?;
        if travelling
            || !named(
                slot,
                "IsEnable",
                invoke_value::<bool>(api, skill, "IsEnable"),
            )?
        {
            skills.push(SkillState {
                skill_slot,
                enabled: None,
            });
            continue;
        }
        let (machine, phase, _) = named(slot, "state", read_skill_fsm_state(api, skill, fields))?;
        let (state, attack_phase) = named(slot, "state", machine_state(machine.as_deref(), phase))?;
        let lock = api
            .field_value::<*mut Object>(skill, lock_field as *mut FieldInfo)
            .map_err(|error| error.to_string())? as usize;
        let attack = api
            .invoke(skill, "GetAttackTarget", &mut [])
            .map_err(|error| format!("GetSkills()[{slot}].GetAttackTarget: {error}"))?
            as usize;
        let weapons = named(slot, "GetWeapons", read_weapons(api, skill))?;
        targets.push((skills.len(), lock, attack));
        skills.push(SkillState {
            skill_slot,
            enabled: Some(EnabledSkill {
                lock_target: None,
                attack_target: None,
                state,
                attack_phase,
                attack_time: api
                    .field_value::<i32>(skill, fields.attack_time as *mut FieldInfo)
                    .map_err(|error| error.to_string())?,
                current_attack_interval: named(
                    slot,
                    "GetCurrentAttackInterval",
                    invoke_value::<i32>(api, skill, "GetCurrentAttackInterval"),
                )?,
                attack_count: named(
                    slot,
                    "GetAttackCount",
                    invoke_value::<i32>(api, skill, "GetAttackCount"),
                )?,
                perform_count: named(slot, "performCount", read_perform_count(api, skill, fields))?,
                attack_range: named(
                    slot,
                    "GetAttackRange",
                    invoke_value::<FixedPoint>(api, skill, "GetAttackRange"),
                )?
                .raw,
                splash_range: named(
                    slot,
                    "GetSplashRange",
                    invoke_value::<FixedPoint>(api, skill, "GetSplashRange"),
                )?
                .raw,
                attack_damage: named(
                    slot,
                    "GetNormalDamage",
                    invoke_int_value(api, skill, "GetNormalDamage", 0),
                )?,
                weapons,
            }),
        });
    }
    Ok((skills, targets))
}

/// `SkillAttackController.performCount` of a skill's attack controller.
fn read_perform_count(
    api: Api,
    skill: *mut Object,
    fields: SkillStateFields,
) -> Result<i32, String> {
    let controller = api
        .field_value::<*mut Object>(skill, fields.attack_controller as *mut FieldInfo)
        .map_err(|error| error.to_string())?;
    if controller.is_null() {
        return Err("the skill has no attack controller".into());
    }
    api.field_value::<i32>(controller, fields.perform_count as *mut FieldInfo)
        .map_err(|error| error.to_string())
}

/// The recorded state of a skill from its state class and phase controller.
fn machine_state(
    machine: Option<&str>,
    phase: Option<&str>,
) -> Result<(SkillMachineState, Option<AttackPhase>), String> {
    let state = match machine {
        Some("SkillIdleState") => SkillMachineState::Idle,
        Some("SkillPrepareState") => SkillMachineState::Prepare,
        Some("SkillAttackState") => SkillMachineState::Attack,
        Some("SkillCoolingState") => SkillMachineState::Cooling,
        Some("SkillReloadingState") => SkillMachineState::Reloading,
        Some("SkillLockState") => SkillMachineState::Lock,
        other => return Err(format!("is in state {other:?}")),
    };
    let attack_phase = match phase {
        None => None,
        Some("before") => Some(AttackPhase::Before),
        Some("attacking") => Some(AttackPhase::Attacking),
        Some("after") => Some(AttackPhase::After),
        Some(other) => return Err(format!("is in attack phase {other}")),
    };
    Ok((state, attack_phase))
}

/// A skill's weapons, ascending by index: each one's pose, null for one
/// without a `FightTransform`.
fn read_weapons(api: Api, skill: *mut Object) -> Result<Vec<WeaponState>, String> {
    let weapon_list = invoke_object(api, skill, "GetWeapons")?;
    let mut weapons = Vec::new();
    for weapon_slot in 0..list_count(api, weapon_list, 1_024)? {
        let weapon = list_item(api, weapon_list, weapon_slot)?;
        let weapon_data = invoke_object(api, weapon, "GetWeaponData")?;
        let weapon_index = invoke_value::<i32>(api, weapon_data, "get_Index")?;
        let transform = api
            .invoke(weapon, "GetFightTransform", &mut [])
            .map_err(|error| error.to_string())?;
        let pose = if transform.is_null() {
            None
        } else {
            Some(QPose {
                position: vec3(invoke_value::<FixedVec3>(
                    api,
                    transform,
                    "GetPositionInt3D",
                )?),
                rotation: invoke_value::<FixedPoint>(api, transform, "GetRotationInt")?.raw,
            })
        };
        weapons.push(WeaponState { weapon_index, pose });
    }
    weapons.sort_by_key(|weapon| weapon.weapon_index);
    Ok(weapons)
}

/// Names the call a skill's read failed in, and the skill's slot.
fn named<T>(slot: i32, call: &str, result: Result<T, String>) -> Result<T, String> {
    result.map_err(|error| format!("GetSkills()[{slot}].{call}: {error}"))
}

/// Calls a method that takes one `System.Int32` and answers one.
fn invoke_int_value(
    api: Api,
    object: *mut Object,
    method: &str,
    argument: i32,
) -> Result<i32, String> {
    let mut argument = argument;
    api.invoke_value(
        object,
        method,
        &mut [std::ptr::from_mut(&mut argument).cast::<std::ffi::c_void>()],
    )
    .map_err(|error| error.to_string())
}

/// Each `Buff` in a unit's `BuffManager.buffs`, in the build's order, with
/// the pointer of its `source`, still to be numbered.
fn read_buffs(api: Api, manager: *mut Object) -> Result<Vec<(BuffState, usize)>, String> {
    let class = api
        .object_class(manager)
        .ok_or("a BuffManager has no class")?;
    let field = api
        .field(class, "buffs")
        .map_err(|error| error.to_string())?;
    let list: *mut Object = api
        .field_value(manager, field)
        .map_err(|error| format!("BuffManager.buffs: {error}"))?;
    let mut buffs = Vec::new();
    for index in 0..list_count(api, list, 10_000)? {
        let buff = list_item(api, list, index)?;
        let data: *mut Object = buff_field(api, buff, "data")?;
        let kind = match api.object_class_name(data).as_str() {
            "BuffData" => BuffDataKind::Buff,
            "BurrowTech" => BuffDataKind::Technology,
            other => return Err(format!("a buff's data is a {other}")),
        };
        let id = invoke_value::<i32>(api, buff, "GetBuffID")?;
        let team_controller: *mut Object = buff_field(api, buff, "sourceTeamController")?;
        if team_controller.is_null() {
            return Err(format!("buff {id} has no sourceTeamController"));
        }
        let team = invoke_value::<i32>(api, team_controller, "GetTeamIndex")?;
        // `Buff.Init` gives a buff whose row `IsAdditiveEffect` an
        // `IBEC_AdditiveEffectBuff`, which then answers its `GetData`.
        let rate: *mut Object = buff_field(api, buff, "buffDataFloatRate")?;
        let stacks = if api.object_class_name(rate) == "IBEC_AdditiveEffectBuff" {
            buff_field::<i32>(api, rate, "additiveStack")?
        } else {
            0
        };
        buffs.push((
            BuffState {
                data: BuffDataRef {
                    kind,
                    id: u32::try_from(id).map_err(|_| format!("invalid buff id {id}"))?,
                },
                source: None,
                source_team: u32::try_from(team)
                    .map_err(|_| format!("invalid team index {team}"))?,
                elapsed: buff_field(api, buff, "durationTime")?,
                duration: buff_field(api, buff, "maxDurationtime")?,
                step: buff_field(api, buff, "stepTime")?,
                stacks,
            },
            buff_field::<*mut Object>(api, buff, "source")? as usize,
        ));
    }
    Ok(buffs)
}

/// A searching construction's main skill, as a recording holds it, and its
/// `FightSkill.lockTarget` pointer to resolve; none for a tower, a wall, or
/// any construction whose row does not search
/// (`ConstructionData.IsEnableSearchTarget`).
fn read_building_skill(
    api: Api,
    building: *mut Object,
    metadata: &Metadata,
) -> Result<Option<(BuildingSkill, usize)>, String> {
    if api.object_class_name(building) != "FightConstruction" {
        return Ok(None);
    }
    let data = invoke_object(api, building, "GetConstructionData")
        .map_err(|error| format!("FightConstruction.GetConstructionData: {error}"))?;
    if !invoke_value::<bool>(api, data, "IsEnableSearchTarget")? {
        return Ok(None);
    }
    let skill = invoke_object(api, building, "GetMainSkill")
        .map_err(|error| format!("FightConstruction.GetMainSkill: {error}"))?;
    let lock_field = metadata
        .fight_skill_lock_target
        .ok_or("FightSkill.lockTarget is unresolved")?;
    let lock = api
        .field_value::<*mut Object>(skill, lock_field as *mut FieldInfo)
        .map_err(|error| error.to_string())? as usize;
    let weapons = read_weapons(api, skill)
        .map_err(|error| format!("FightConstruction main skill GetWeapons: {error}"))?
        .into_iter()
        .map(|weapon| {
            weapon
                .pose
                .map(|pose| BuildingWeapon {
                    rotation: pose.rotation,
                    weapon_index: weapon.weapon_index,
                })
                .ok_or_else(|| {
                    format!(
                        "a searching construction's weapon {} has no FightTransform",
                        weapon.weapon_index
                    )
                })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(Some((
        BuildingSkill {
            lock_target: None,
            weapons,
        },
        lock,
    )))
}

fn read_building(
    api: Api,
    building: *mut Object,
    team_id: u32,
    metadata: &Metadata,
) -> Result<RawBuilding, String> {
    let transform = invoke_object(api, building, "GetFightTransform")
        .map_err(|error| format!("FightCrystal.GetFightTransform: {error}"))?;
    let position = vec3(invoke_value::<FixedVec3>(
        api,
        transform,
        "GetPositionInt3D",
    )?);
    let bounds = invoke_value::<FixedRect>(api, building, "GetBoundsRect")?;
    let building_type = invoke_value::<i32>(api, building, "GetBuildingType")?;
    let life = invoke_value::<i32>(api, building, "GetLife")?;
    let max_life = invoke_value::<i32>(api, building, "GetMaxLife")?;
    let available = invoke_value::<bool>(api, building, "IsAvaliable")?;
    let mut visibility = 0_i32;
    let targetable = api
        .invoke_value::<bool>(building, "IsValidTarget", &mut [argument(&mut visibility)])
        .map_err(|error| error.to_string())?;
    let data = invoke_object(api, building, "GetBuildingData")?;
    let collision_enabled = invoke_value::<bool>(api, data, "get_EnableCollision")?;
    let (skill, skill_lock) = read_building_skill(api, building, metadata)?
        .map_or((None, 0), |(skill, lock)| (Some(skill), lock));
    Ok(RawBuilding {
        pointer: building as usize,
        skill_lock,
        state: BuildingState {
            building_id: 0,
            team_id,
            building_type_id: u32::try_from(building_type)
                .map_err(|_| format!("invalid building type {building_type}"))?,
            position,
            bounds_width: bounds.size.x.raw,
            bounds_height: bounds.size.y.raw,
            life: GaugeI32 {
                current: life,
                maximum: max_life,
            },
            available,
            targetable,
            collision_enabled,
            skill,
        },
    })
}

/// `AdvancedEnergyShieldSystem.GetActiveEnergyShields`, in list order.
fn read_active_shield_orders(
    api: Api,
    shield_system: *mut Object,
    fight_group: *mut Object,
) -> Result<BTreeMap<usize, u32>, String> {
    let active = api
        .invoke(
            shield_system,
            "GetActiveEnergyShields",
            &mut [object_argument(fight_group)],
        )
        .map_err(|error| format!("AdvancedEnergyShieldSystem.GetActiveEnergyShields: {error}"))?;
    if active.is_null() {
        return Err("AdvancedEnergyShieldSystem returned a null shield list".into());
    }
    let mut active_orders = BTreeMap::new();
    for index in 0..list_count(api, active, 100_000)? {
        let shield = list_item(api, active, index)?;
        if shield.is_null() {
            return Err(format!("active shield list contains null at index {index}"));
        }
        if active_orders
            .insert(
                shield as usize,
                u32::try_from(index).map_err(|_| "active shield order overflow".to_owned())?,
            )
            .is_some()
        {
            return Err("active shield list contains a duplicate object".into());
        }
    }
    Ok(active_orders)
}

#[allow(clippy::too_many_lines)]
fn read_team_shields(
    api: Api,
    shield_system: *mut Object,
    fight_group: *mut Object,
    team_controller: *mut Object,
    team_id: u32,
    metadata: &Metadata,
) -> Result<Vec<RawShield>, String> {
    let all = api
        .invoke(
            shield_system,
            "GetEnergyShields",
            &mut [object_argument(fight_group)],
        )
        .map_err(|error| format!("AdvancedEnergyShieldSystem.GetEnergyShields: {error}"))?;
    if all.is_null() {
        return Err("AdvancedEnergyShieldSystem returned a null full shield list".into());
    }
    let mut active_groups = BTreeMap::new();
    active_groups.insert(
        fight_group as usize,
        read_active_shield_orders(api, shield_system, fight_group)?,
    );
    let mut result = Vec::new();
    let mut all_pointers = BTreeSet::new();
    for index in 0..list_count(api, all, 100_000)? {
        let shield = list_item(api, all, index)?;
        if shield.is_null() {
            return Err(format!("shield list contains null at index {index}"));
        }
        let pointer = shield as usize;
        if !all_pointers.insert(pointer) {
            return Err("shield list contains a duplicate object".into());
        }
        let active = invoke_value::<bool>(api, shield, "get_IsActive")
            .map_err(|error| format!("FightEnergyShield.get_IsActive: {error}"))?;
        let data = invoke_object(api, shield, "get_EnergyShieldData")
            .map_err(|error| format!("FightEnergyShield.get_EnergyShieldData: {error}"))?;
        let source_kind = shield_source_kind(api, data, metadata)?;
        let owner = api
            .invoke(shield, "GetOwner", &mut [])
            .map_err(|error| format!("FightEnergyShield.GetOwner: {error}"))?
            as usize;
        // `OnActorChangeTeam` moves a carried shield only between the active
        // lists. Its readonly team controller and full-list registration stay.
        let active_group = if active && source_kind == ShieldSourceKind::OwnerAdvanced {
            if owner == 0 {
                return Err("active carried shield has no owner".into());
            }
            let owner_team = invoke_object(api, owner as *mut Object, "GetCurrentTeamController")?;
            let team = invoke_object(api, owner_team, "GetTeam")?;
            invoke_object(api, team, "GetFightGroup")?
        } else {
            fight_group
        };
        if let std::collections::btree_map::Entry::Vacant(entry) =
            active_groups.entry(active_group as usize)
        {
            entry.insert(read_active_shield_orders(api, shield_system, active_group)?);
        }
        let active_order = active_groups[&(active_group as usize)]
            .get(&pointer)
            .copied();
        if active != active_order.is_some() {
            return Err(format!(
                "FightEnergyShield at 0x{pointer:x} active flag disagrees with active list membership"
            ));
        }
        let native_team = invoke_object(api, shield, "GetTeamController")
            .map_err(|error| format!("FightEnergyShield.GetTeamController: {error}"))?;
        if native_team != team_controller {
            return Err(format!(
                "FightEnergyShield at 0x{pointer:x} returned a different team controller"
            ));
        }
        let native_team_index = invoke_value::<i32>(api, native_team, "GetTeamIndex")
            .map_err(|error| format!("FightTeamController.GetTeamIndex: {error}"))?;
        if u32::try_from(native_team_index).ok() != Some(team_id) {
            return Err(format!(
                "FightEnergyShield at 0x{pointer:x} belongs to team {native_team_index}, enumerated under {team_id}"
            ));
        }
        let short_lived = invoke_value::<bool>(api, shield, "IsShortLifeTime")
            .map_err(|error| format!("FightEnergyShield.IsShortLifeTime: {error}"))?;
        let reset_next_round = invoke_value::<bool>(api, shield, "IsResetNextRound")
            .map_err(|error| format!("FightEnergyShield.IsResetNextRound: {error}"))?;
        let round_policy = if short_lived {
            ShieldRoundPolicy::DestroyAtRoundEnd
        } else if reset_next_round {
            ShieldRoundPolicy::ResetToMax
        } else {
            ShieldRoundPolicy::RetainState
        };
        let transform = invoke_object(api, shield, "GetFightTransform")
            .map_err(|error| format!("FightEnergyShield.GetFightTransform: {error}"))?;
        let position = vec3(
            invoke_value::<FixedVec3>(api, transform, "GetPositionInt3D")
                .map_err(|error| format!("FightTransform.GetPositionInt3D: {error}"))?,
        );
        result.push(RawShield {
            pointer,
            owner,
            state: ShieldState {
                shield_id: 0,
                controller: if source_kind == ShieldSourceKind::OwnerAdvanced {
                    let class = api
                        .object_class(data)
                        .ok_or("shield controller has no class")?;
                    let field = api
                        .field(class, "energyRecord")
                        .map_err(|error| error.to_string())?;
                    Some(ShieldControllerState {
                        recover_due_tick: provenance::shield_recovery(api, data)?,
                        enabled: invoke_value::<bool>(api, data, "IsEnable")
                            .map_err(|error| format!("EnergyShieldBehaviour.IsEnable: {error}"))?,
                        energy_record: api.field_value::<i32>(data, field).map_err(|error| {
                            format!("AdvancedEnergyShieldController.energyRecord: {error}")
                        })?,
                    })
                } else {
                    None
                },
                team_id,
                source_kind,
                owner: None,
                position,
                radius: invoke_value::<FixedPoint>(api, shield, "GetRadius")
                    .map_err(|error| format!("FightEnergyShield.GetRadius: {error}"))?
                    .raw,
                energy: GaugeI32 {
                    current: invoke_value::<i32>(api, shield, "GetEnergy")
                        .map_err(|error| format!("FightEnergyShield.GetEnergy: {error}"))?,
                    maximum: invoke_value::<i32>(api, shield, "GetMaxEnergy")
                        .map_err(|error| format!("FightEnergyShield.GetMaxEnergy: {error}"))?,
                },
                round_policy,
                active,
                active_order,
            },
        });
    }
    for pointer in active_groups[&(fight_group as usize)].keys() {
        if all_pointers.contains(pointer) {
            continue;
        }
        // A foreign carried shield is registered in its original full list.
        // Check that registration rather than silently dropping the old guard.
        let shield = *pointer as *mut Object;
        let original_team = invoke_object(api, shield, "GetTeamController")?;
        let original = invoke_object(api, original_team, "GetTeam")?;
        let original_group = invoke_object(api, original, "GetFightGroup")?;
        let original_all = api
            .invoke(
                shield_system,
                "GetEnergyShields",
                &mut [object_argument(original_group)],
            )
            .map_err(|error| error.to_string())?;
        let mut found = false;
        for index in 0..list_count(api, original_all, 100_000)? {
            found |= list_item(api, original_all, index)? == shield;
        }
        if !found {
            return Err(format!(
                "active shield 0x{pointer:x} is absent from its original full shield list"
            ));
        }
    }
    Ok(result)
}

fn shield_source_kind(
    api: Api,
    data: *mut Object,
    metadata: &Metadata,
) -> Result<ShieldSourceKind, String> {
    let class =
        api.object_class(data)
            .ok_or_else(|| "shield data source has no runtime class".to_owned())? as usize;
    if class == metadata.energy_shield_contraption_class {
        Ok(ShieldSourceKind::Contraption)
    } else if class == metadata.commander_energy_shield_class {
        Ok(ShieldSourceKind::CommanderSkill)
    } else if class == metadata.owner_advanced_shield_class {
        Ok(ShieldSourceKind::OwnerAdvanced)
    } else if class == metadata.spawned_temporary_shield_class {
        Ok(ShieldSourceKind::SpawnedTemporary)
    } else {
        Err(format!(
            "unsupported shield data source {}",
            api.object_class_name(data)
        ))
    }
}

fn read_projectiles(
    runtime: &Runtime,
    capture: &mut CaptureState,
) -> Result<Vec<ProjectileState>, String> {
    let fight = runtime.current_fight();
    let modules = runtime
        .api
        .invoke(fight, "GetModules", &mut [])
        .map_err(|error| error.to_string())?;
    let system = find_module(
        runtime.api,
        modules,
        capture.metadata.projectile_system_class,
        "ProjectileSystem",
    )?;
    let controllers: *mut Object = runtime
        .api
        .field_value(
            system,
            capture.metadata.projectile_controllers as *mut FieldInfo,
        )
        .map_err(|error| error.to_string())?;
    let mut seen = BTreeSet::new();
    let mut projectiles = Vec::new();
    for index in 0..list_count(runtime.api, controllers, 100_000)? {
        let controller = list_item(runtime.api, controllers, index)?;
        let projectile = invoke_object(runtime.api, controller, "GetFightProjectile")?;
        let pointer = projectile as usize;
        seen.insert(pointer);
        let id = match capture.projectile_ids.get(&pointer) {
            Some(id) => *id,
            None => allocate(&mut capture.next_projectile_id, "projectile")?,
        };
        capture.projectile_ids.entry(pointer).or_insert(id);
        let state = read_projectile(runtime.api, controller, projectile, id, capture)?;
        capture
            .object_teams
            .insert(ObjectRef::new(ObjectKind::Projectile, id), state.team_id);
        projectiles.push(state);
    }
    capture
        .projectile_ids
        .retain(|pointer, _| seen.contains(pointer));
    Ok(projectiles)
}

/// `TeamTranslationSystem`'s units being turned, each with its entry.
fn read_control(
    runtime: &Runtime,
    capture: &CaptureState,
) -> Result<Vec<(ObjectRef, ControlState)>, String> {
    let metadata = capture.metadata.control;
    let modules = runtime
        .api
        .invoke(runtime.current_fight(), "GetModules", &mut [])
        .map_err(|error| error.to_string())?;
    let system = find_module(
        runtime.api,
        modules,
        metadata.system_class,
        "TeamTranslationSystem",
    )?;
    control::read(runtime.api, system, &metadata, capture)
}

fn read_rebirths(runtime: &Runtime, capture: &CaptureState) -> Result<Vec<RebirthState>, String> {
    let metadata = capture.metadata.rebirth;
    let modules = runtime
        .api
        .invoke(runtime.current_fight(), "GetModules", &mut [])
        .map_err(|error| error.to_string())?;
    let system = find_module(
        runtime.api,
        modules,
        metadata.system_class,
        "DeadEffectSystem",
    )?;
    rebirth::read(runtime.api, system, &metadata, capture)
}

pub(crate) fn find_module(
    api: Api,
    modules: *mut Object,
    class: usize,
    label: &str,
) -> Result<*mut Object, String> {
    for index in 0..list_count(api, modules, 128)? {
        let candidate = list_item(api, modules, index)?;
        if api.object_class(candidate).map(|value| value as usize) == Some(class) {
            return Ok(candidate);
        }
    }
    Err(format!("{label} module is unavailable"))
}

fn read_projectile(
    api: Api,
    controller: *mut Object,
    projectile: *mut Object,
    id: u64,
    capture: &CaptureState,
) -> Result<ProjectileState, String> {
    let owner = api
        .invoke(projectile, "GetOwner", &mut [])
        .map_err(|error| error.to_string())?;
    let target = api
        .invoke(projectile, "GetTarget", &mut [])
        .map_err(|error| error.to_string())?;
    let owner_ref = object_ref_from_pointer(owner as usize, capture);
    let target_ref = object_ref_from_pointer(target as usize, capture);
    let team_controller = invoke_object(api, controller, "GetTeamController")?;
    let team_index = invoke_value::<i32>(api, team_controller, "GetTeamIndex")?;
    let team_id = u32::try_from(team_index)
        .map_err(|_| format!("invalid projectile team index {team_index}"))?;
    let transform = invoke_object(api, projectile, "GetFightTransform")
        .map_err(|error| format!("FightProjectile.GetFightTransform: {error}"))?;
    let position = vec3(invoke_value::<FixedVec3>(
        api,
        transform,
        "GetPositionInt3D",
    )?);
    // A live projectile never rotates and is released only on its way back to
    // the pool; the recording leaves both out and refuses a build that sets
    // either.
    let orientation = invoke_value::<FixedPoint>(api, transform, "GetRotationInt")?.raw;
    if orientation != 0 || invoke_value::<bool>(api, projectile, "IsRelease")? {
        return Err(format!(
            "projectile {id} has orientation {orientation} or is already released"
        ));
    }
    let target_info = invoke_object(api, projectile, "GetTargetInfo")?;
    let cached_target_position = vec3(invoke_value::<FixedVec3>(api, target_info, "GetPosition")?);
    let cached_target_radius = invoke_value::<FixedPoint>(api, target_info, "GetRadius")?.raw;
    let life = invoke_value::<i32>(api, projectile, "GetLife")?;
    let max_life = invoke_value::<i32>(api, projectile, "GetMaxLife")?;
    let in_energy_shields: *mut Object = api
        .field_value(
            controller,
            capture.metadata.projectile_in_energy_shields as *mut FieldInfo,
        )
        .map_err(|error| error.to_string())?;
    let mut spawn_containing_shields = Vec::new();
    for index in 0..list_count(api, in_energy_shields, 100_000)? {
        let shield = list_item(api, in_energy_shields, index)?;
        let shield_id = capture.shield_ids.get(&(shield as usize)).ok_or_else(|| {
            format!(
                "ProjectileController.inEnergyShields references unknown shield 0x{:x}",
                shield as usize
            )
        })?;
        spawn_containing_shields.push(ObjectRef::new(ObjectKind::Shield, *shield_id));
    }
    spawn_containing_shields.sort_unstable();
    spawn_containing_shields.dedup();
    Ok(ProjectileState {
        projectile_id: id,
        team_id,
        owner: owner_ref,
        position,
        target: target_ref,
        cached_target_position,
        cached_target_radius,
        move_range: api
            .field_value::<i64>(
                projectile,
                capture.metadata.projectile_move_range as *mut FieldInfo,
            )
            .map_err(|error| format!("FightProjectile.moveRange: {error}"))?,
        life: GaugeI32 {
            current: life,
            maximum: max_life,
        },
        spawn_containing_shields,
    })
}

#[allow(clippy::too_many_lines)]
fn transition_events(
    traces: &[NativeTrace],
    capture: &CaptureState,
) -> Result<TransitionEvents, String> {
    let mut events = Vec::<Event>::new();
    let resolve =
        |source: Option<provenance::Cause>| source.map(|cause| cause.resolve(capture)).transpose();
    for trace in traces {
        match *trace {
            NativeTrace::BattleSkillResolved {
                skill_id,
                team_id,
                sub_index,
                position,
                radius,
                interrupted_by,
            } => {
                let interrupted_by = (interrupted_by != 0)
                    .then(|| {
                        capture
                            .shield_ids
                            .get(&interrupted_by)
                            .map(|id| ObjectRef::new(ObjectKind::Shield, *id))
                            .ok_or("intercepting shield was never numbered")
                    })
                    .transpose()?;
                events.push(event(
                    Some(ObjectRef::new(ObjectKind::BattleSkill, skill_id)),
                    None,
                    Some(team_id),
                    None,
                    EventPayload::BattleSkillResolved {
                        interrupted_by,
                        position,
                        radius,
                        sub_index,
                    },
                ));
            }
            NativeTrace::UnitTeamChanged {
                unit,
                previous_team_id,
                new_team_id,
            } => {
                let reference = provenance::Cause::Pending(unit).resolve(capture)?;
                events.push(event(
                    Some(reference),
                    None,
                    None,
                    None,
                    EventPayload::UnitTeamChanged {
                        previous_team_id,
                        new_team_id,
                    },
                ));
            }
            NativeTrace::ProjectileReleased {
                projectile_id,
                owner,
                target,
                skill_slot,
                weapon_index,
            } => {
                let source = object_ref_from_pointer(owner, capture);
                events.push(event(
                    Some(ObjectRef::new(ObjectKind::Projectile, projectile_id)),
                    source,
                    source.and_then(|value| capture.object_teams.get(&value).copied()),
                    object_ref_from_pointer(target, capture),
                    EventPayload::ProjectileReleased {
                        skill_slot,
                        weapon_index,
                    },
                ));
            }
            NativeTrace::ProjectileRemoved {
                projectile_id,
                owner,
                target,
                position,
                intercepted,
                absorbed_by,
                absorbed_by_pointer,
            } => {
                let absorbed_by = match absorbed_by_pointer {
                    Some(pointer) => {
                        Some(object_ref_from_pointer(pointer, capture).ok_or_else(|| {
                            format!("absorbing shield 0x{pointer:x} was never numbered")
                        })?)
                    }
                    None => absorbed_by,
                };
                let subject = Some(ObjectRef::new(ObjectKind::Projectile, projectile_id));
                let source = object_ref_from_pointer(owner, capture);
                events.push(event(
                    subject,
                    source,
                    source.and_then(|value| capture.object_teams.get(&value).copied()),
                    object_ref_from_pointer(target, capture),
                    EventPayload::ProjectileRemoved {
                        position,
                        intercepted,
                        absorbed_by,
                    },
                ));
            }
            NativeTrace::Damage {
                source,
                source_team_id,
                target,
                amount,
                projectile,
                skill_slot,
            } => {
                let source = resolve(source)?;
                events.push(event(
                    projectile,
                    source,
                    source_team_id.or_else(|| {
                        source.and_then(|value| capture.object_teams.get(&value).copied())
                    }),
                    Some(target),
                    EventPayload::Damage { amount, skill_slot },
                ));
            }
            NativeTrace::DamageUnresolved {
                source,
                source_team_id,
                target,
                amount,
                projectile,
                skill_slot,
            } => {
                let source = resolve(source)?;
                let target = object_ref_from_pointer(target, capture).ok_or_else(|| {
                    format!(
                        "damage target 0x{target:x}, a {}, is absent from the MCFR identity map",
                        native_class_name(target)
                    )
                })?;
                events.push(event(
                    projectile,
                    source,
                    source_team_id.or_else(|| {
                        source.and_then(|value| capture.object_teams.get(&value).copied())
                    }),
                    Some(target),
                    EventPayload::Damage { amount, skill_slot },
                ));
            }
            NativeTrace::UnitDiedUnresolved {
                unit,
                position,
                source,
                source_team_id,
                reason,
            } => {
                let source = resolve(source)?;
                let subject = object_ref_from_pointer(unit, capture)
                    .ok_or_else(|| format!("dead unit 0x{unit:x} was never numbered"))?;
                events.push(event(
                    Some(subject),
                    source,
                    source_team_id.or_else(|| {
                        source.and_then(|value| capture.object_teams.get(&value).copied())
                    }),
                    None,
                    EventPayload::UnitDied { position, reason },
                ));
            }
            NativeTrace::UnitDied {
                unit_id,
                position,
                source,
                source_team_id,
                reason,
            } => {
                let source = resolve(source)?;
                events.push(event(
                    Some(ObjectRef::new(ObjectKind::Unit, unit_id)),
                    source,
                    source_team_id.or_else(|| {
                        source.and_then(|value| capture.object_teams.get(&value).copied())
                    }),
                    None,
                    EventPayload::UnitDied { position, reason },
                ));
            }
            NativeTrace::BuildingDestroyed {
                building_id,
                position,
                reason,
                attribution,
            } => {
                events.push(event(
                    Some(ObjectRef::new(ObjectKind::Building, building_id)),
                    resolve(attribution.source)?,
                    attribution.source_team_id,
                    None,
                    EventPayload::BuildingDestroyed { position, reason },
                ));
            }
            NativeTrace::ShieldCreated {
                shield_id,
                team_id,
                source_kind,
                position,
            } => {
                events.push(event(
                    Some(ObjectRef::new(ObjectKind::Shield, shield_id)),
                    Some(provenance::shield_event_source(capture, shield_id)?),
                    Some(team_id),
                    None,
                    EventPayload::ShieldCreated {
                        team_id,
                        source_kind,
                        position,
                    },
                ));
            }
            NativeTrace::ShieldDestroyed {
                shield_id,
                position,
                reason,
            } => {
                let subject = ObjectRef::new(ObjectKind::Shield, shield_id);
                let hit = (reason == ShieldDestroyedReason::EnergyDepleted)
                    .then(|| {
                        events.iter().rev().find(|e| {
                            e.target == Some(subject)
                                && matches!(e.payload, EventPayload::Damage { .. })
                        })
                    })
                    .flatten();
                events.push(event(
                    Some(subject),
                    hit.and_then(|e| e.source),
                    hit.and_then(|e| e.source_team_id),
                    None,
                    EventPayload::ShieldDestroyed { position, reason },
                ));
            }
            NativeTrace::TerrainCreated {
                terrain_id,
                team_id,
                terrain_type,
                position,
                radius,
            } => {
                events.push(event(
                    Some(ObjectRef::new(ObjectKind::Terrain, terrain_id)),
                    Some(provenance::terrain_event_source(capture, terrain_id)?),
                    team_id,
                    None,
                    EventPayload::TerrainCreated {
                        team_id,
                        terrain_type,
                        position,
                        radius,
                    },
                ));
            }
            NativeTrace::TerrainRemoved {
                terrain_id,
                position,
                reason,
            } => {
                events.push(event(
                    Some(ObjectRef::new(ObjectKind::Terrain, terrain_id)),
                    None,
                    None,
                    None,
                    EventPayload::TerrainRemoved { position, reason },
                ));
            }
            NativeTrace::UnitCreated {
                unit,
                team_id,
                unit_type_id,
                position,
                ..
            } => {
                let unit_id = *capture.unit_ids.get(&unit).ok_or("unresolved unit birth")?;
                let source = provenance::birth_source(capture, unit_id)?;
                events.push(event(
                    Some(ObjectRef::new(ObjectKind::Unit, unit_id)),
                    Some(source),
                    Some(team_id),
                    None,
                    EventPayload::UnitCreated {
                        team_id,
                        unit_type_id,
                        position,
                    },
                ));
            }
            NativeTrace::BuffApplied {
                applied_by,
                target,
                source,
                source_team_id,
                buff_id,
                duration,
            } => {
                // Buff.Init and Buff.Reset pass the actor that applied the buff.
                // A hit inside a terrain or skill effect can trigger a separate
                // self buff. Only an actorless application inherits that scope.
                let source = match object_ref_from_pointer(source, capture) {
                    Some(actor)
                        if matches!(actor.kind, ObjectKind::Unit | ObjectKind::Building) =>
                    {
                        Some(actor)
                    }
                    other => resolve(applied_by)?.or(other),
                };
                events.push(event(
                    None,
                    source,
                    source_team_id.or_else(|| {
                        source.and_then(|value| capture.object_teams.get(&value).copied())
                    }),
                    Some(buff_target(target, capture)?),
                    EventPayload::BuffApplied { buff_id, duration },
                ));
            }
            NativeTrace::BuffRemoved {
                target,
                buff_id,
                reason,
            } => {
                events.push(event(
                    None,
                    None,
                    None,
                    Some(buff_target(target, capture)?),
                    EventPayload::BuffRemoved { buff_id, reason },
                ));
            }
            NativeTrace::Healing { target, amount } => {
                let target = object_ref_from_pointer(target, capture).ok_or_else(|| {
                    format!(
                        "healed 0x{target:x}, a {}, is absent from the MCFR identity map",
                        native_class_name(target)
                    )
                })?;
                events.push(event(
                    None,
                    None,
                    None,
                    Some(target),
                    EventPayload::Healing { amount },
                ));
            }
        }
    }
    Ok(TransitionEvents { events })
}

/// Resolves a buff target after snapshot and event-only units are numbered.
fn buff_target(target: usize, capture: &CaptureState) -> Result<ObjectRef, String> {
    object_ref_from_pointer(target, capture).ok_or_else(|| {
        format!(
            "buff target 0x{target:x}, a {}, is absent from the MCFR identity map",
            native_class_name(target)
        )
    })
}

/// Whether a native object is a battlefield shield, `FightEnergyShield` or a
/// class derived from it.
fn is_native_shield(pointer: usize, metadata: &Metadata) -> bool {
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() || pointer == 0 {
        return false;
    }
    // SAFETY: runtime is boxed for the adapter process lifetime.
    let api = unsafe { &*runtime }.api;
    api.object_class(pointer as *mut Object)
        .is_some_and(|class| {
            api.class_is_or_inherits(class, metadata.fight_energy_shield_class as *mut Class)
        })
}

/// The runtime class of a native object, for a refusal to name what it met.
fn native_class_name(pointer: usize) -> String {
    let runtime = RUNTIME.load(Ordering::Acquire);
    if runtime.is_null() || pointer == 0 {
        return "<unknown>".into();
    }
    // SAFETY: runtime is boxed for the adapter process lifetime.
    let runtime = unsafe { &*runtime };
    let api = runtime.api;
    let Some(class) = api.object_class(pointer as *mut Object) else {
        return "<classless>".into();
    };
    let name = format!("{}.{}", api.class_namespace(class), api.class_name(class));
    match api.invoke_value::<i32>(pointer as *mut Object, "GetMechID", &mut []) {
        Ok(mech) => format!("{name} of unit type {mech}"),
        Err(_) => name,
    }
}

pub(crate) fn object_ref_from_pointer(pointer: usize, capture: &CaptureState) -> Option<ObjectRef> {
    if pointer == 0 {
        return None;
    }
    capture
        .unit_ids
        .get(&pointer)
        .map(|id| ObjectRef::new(ObjectKind::Unit, *id))
        .or_else(|| {
            capture
                .building_ids
                .get(&pointer)
                .map(|id| ObjectRef::new(ObjectKind::Building, *id))
        })
        .or_else(|| {
            capture
                .projectile_ids
                .get(&pointer)
                .map(|id| ObjectRef::new(ObjectKind::Projectile, *id))
        })
        .or_else(|| {
            capture
                .shield_ids
                .get(&pointer)
                .map(|id| ObjectRef::new(ObjectKind::Shield, *id))
        })
        .or_else(|| {
            capture
                .terrain_ids
                .get(&pointer)
                .map(|id| ObjectRef::new(ObjectKind::Terrain, *id))
        })
}

fn resolve_target_ref(
    api: Api,
    pointer: usize,
    field: &str,
    capture: &CaptureState,
) -> Result<Option<ObjectRef>, String> {
    if pointer == 0 {
        return Ok(None);
    }
    object_ref_from_pointer(pointer, capture)
        .map(Some)
        .ok_or_else(|| {
            let class = api.object_class_name(pointer as *mut Object);
            format!(
                "{field} references {class} at 0x{pointer:x}, absent from the MCFR world snapshot"
            )
        })
}

/// `UnityEngine.AnimatorStateInfo`, as `UnityEngine.AnimationModule` lays it out.
#[repr(C)]
#[derive(Clone, Copy)]
struct AnimatorStateInfo {
    short_name_hash: i32,
    _path: i32,
    full_path_hash: i32,
    normalized_time: f32,
    length: f32,
    speed: f32,
    speed_multiplier: f32,
    _tag: i32,
    _loop: i32,
}

/// `UnityEngine.AnimatorClipInfo`: a clip by its instance and its blend weight.
#[repr(C)]
#[derive(Clone, Copy)]
struct AnimatorClipInfo {
    clip_instance: i32,
    weight: f32,
}

/// The animator layers a pose is read from, at most: a mech's controllers
/// hold two.
const POSE_LAYERS: i32 = 8;
/// The clips one layer blends, at most.
const POSE_CLIPS: usize = 16;

/// Refuses `unit_pose` before arming when the animator types it reads are not
/// in the build.
fn validate_pose_availability(api: Api) -> Result<(), String> {
    for name in ["Animator", "AnimatorClipInfo"] {
        api.class("UnityEngine.AnimationModule.dll", "UnityEngine", name)
            .map_err(|error| format!("the unit_pose channel is unavailable: {name}: {error}"))?;
    }
    Ok(())
}

/// A unit's model as its view animates it: `FightMech.GetMechEventListener()`
/// is the scene's `Mech`, whose `animationController` holds the model's main
/// `Animator`, and each of the animator's layers is one row. A unit whose
/// view holds no animator has none.
fn read_unit_pose(api: Api, unit: *mut Object) -> Result<Vec<UnitPose>, String> {
    let failed = |error: crate::il2cpp::Error| error.to_string();
    let view = api
        .call0::<*mut Object>(unit, "GetMechEventListener")
        .map_err(failed)?;
    let Some(class) = (!view.is_null()).then(|| api.object_class(view)).flatten() else {
        return Ok(Vec::new());
    };
    // A listener that is not a `Mech` carries no model of its own.
    let Ok(field) = api.field(class, "animationController") else {
        return Ok(Vec::new());
    };
    let controller = api
        .field_value::<*mut Object>(view, field)
        .map_err(failed)?;
    if controller.is_null() {
        return Ok(Vec::new());
    }
    let animator = api
        .call0::<*mut Object>(controller, "GetMainAnimator")
        .map_err(failed)?;
    if animator.is_null() {
        return Ok(Vec::new());
    }
    let layers = api
        .call0::<i32>(animator, "get_layerCount")
        .map_err(failed)?;
    let animator_speed = api.call0::<f32>(animator, "get_speed").map_err(failed)?;
    let mut rows = Vec::new();
    for layer in 0..layers.clamp(0, POSE_LAYERS) {
        let mut index = layer;
        let mut at = || [argument(&mut index)];
        let state: AnimatorStateInfo = api
            .invoke_value(animator, "GetCurrentAnimatorStateInfo", &mut at())
            .map_err(failed)?;
        let in_transition: bool = api
            .invoke_value(animator, "IsInTransition", &mut at())
            .map_err(failed)?;
        let next_state = if in_transition {
            let next: AnimatorStateInfo = api
                .invoke_value(animator, "GetNextAnimatorStateInfo", &mut at())
                .map_err(failed)?;
            Some(next.full_path_hash)
        } else {
            None
        };
        let layer_weight: f32 = api
            .invoke_value(animator, "GetLayerWeight", &mut at())
            .map_err(failed)?;
        let layer_name = api
            .invoke(animator, "GetLayerName", &mut at())
            .and_then(|name| api.string_to_rust(name.cast::<StringObject>()))
            .map_err(failed)?;
        let infos = api
            .invoke(animator, "GetCurrentAnimatorClipInfo", &mut at())
            .and_then(|array| api.value_array::<AnimatorClipInfo>(array, POSE_CLIPS))
            .map_err(failed)?;
        let mut clips = Vec::with_capacity(infos.len());
        for info in infos {
            clips.push(PoseClip {
                name: clip_name(api, info.clip_instance)?,
                weight: info.weight,
            });
        }
        rows.push(UnitPose {
            unit: ObjectRef::new(ObjectKind::Unit, 0),
            layer: u8::try_from(layer).map_err(|_| "animator layer overflow".to_owned())?,
            layer_name,
            layer_weight,
            state: state.full_path_hash,
            state_name: state.short_name_hash,
            normalized_time: state.normalized_time,
            state_length: state.length,
            state_speed: state.speed * state.speed_multiplier,
            next_state,
            clips,
            animator_speed,
        });
    }
    Ok(rows)
}

/// A clip's asset name by its instance, read once per clip:
/// `AnimatorClipInfo.InstanceIDToAnimationClipPPtr`, then `Object.name`.
fn clip_name(api: Api, instance: i32) -> Result<String, String> {
    thread_local! {
        static NAMES: std::cell::RefCell<std::collections::HashMap<i32, String>> =
            std::cell::RefCell::new(std::collections::HashMap::new());
    }
    if let Some(name) = NAMES.with(|names| names.borrow().get(&instance).cloned()) {
        return Ok(name);
    }
    let failed = |error: crate::il2cpp::Error| error.to_string();
    let class = api
        .class(
            "UnityEngine.AnimationModule.dll",
            "UnityEngine",
            "AnimatorClipInfo",
        )
        .map_err(failed)?;
    let mut id = instance;
    let clip = api
        .invoke_static(
            class,
            "InstanceIDToAnimationClipPPtr",
            &mut [argument(&mut id)],
        )
        .map_err(failed)?;
    let name = if clip.is_null() {
        String::new()
    } else {
        let name = api.call0::<*mut Object>(clip, "get_name").map_err(failed)?;
        api.string_to_rust(name.cast::<StringObject>())
            .map_err(failed)?
    };
    NAMES.with(|names| names.borrow_mut().insert(instance, name.clone()));
    Ok(name)
}

/// The main skill's state machine state, its attack phase, and `IsIdle`.
type SkillStateReading = (Option<String>, Option<&'static str>, Option<bool>);

fn read_skill_fsm_state(
    api: Api,
    skill: *mut Object,
    fields: SkillStateFields,
) -> Result<SkillStateReading, String> {
    let object = |owner: *mut Object, field: usize| {
        api.field_value::<*mut Object>(owner, field as *mut FieldInfo)
            .map_err(|error| error.to_string())
    };
    let controller = object(skill, fields.state_controller)?;
    let state = if controller.is_null() {
        None
    } else {
        let fsm = object(controller, fields.state_fsm)?;
        if fsm.is_null() {
            None
        } else {
            let current = object(fsm, fields.fsm_current)?;
            (!current.is_null()).then(|| api.object_class_name(current))
        }
    };
    let attack = object(skill, fields.attack_controller)?;
    let phase = if attack.is_null() {
        None
    } else {
        let current = object(attack, fields.current)?;
        if current.is_null() {
            None
        } else if current == object(attack, fields.before)? {
            Some("before")
        } else if current == object(attack, fields.attacking)? {
            Some("attacking")
        } else if current == object(attack, fields.after)? {
            Some("after")
        } else {
            Some("other")
        }
    };
    let is_idle = api
        .field_value::<bool>(skill, fields.is_idle as *mut FieldInfo)
        .map_err(|error| error.to_string())?;
    Ok((state, phase, Some(is_idle)))
}

/// Every `Check` call completed since the previous snapshot, in call order.
///
/// A call is made inside the update the snapshot closes, so the calls since
/// the previous snapshot are this tick's.
fn drain_skill_attackable_checker_calls(
    api: Api,
    snapshot_native_tick: u64,
    capture: &mut CaptureState,
) -> Result<Vec<SkillAttackableCheck>, String> {
    if !capture.open_checker_calls.is_empty() {
        capture.completed_checker_calls.clear();
        return Err(format!(
            "checker snapshot at native tick {snapshot_native_tick} has {} unreturned calls",
            capture.open_checker_calls.len()
        ));
    }
    let mut raw_calls = std::mem::take(&mut capture.completed_checker_calls);
    raw_calls.sort_by_key(|call| call.entry.invocation_ordinal);
    let mut checker_calls = Vec::with_capacity(raw_calls.len());
    for call in raw_calls {
        checker_calls.push(SkillAttackableCheck {
            invocation_ordinal: call.entry.invocation_ordinal,
            source_actor: resolve_checker_actor_ref(
                call.entry.source_actor,
                "checker source actor",
                capture,
            )?,
            skill_slot: skill_slot_in_owner(
                api,
                call.entry.skill as *mut Object,
                call.entry.source_actor as *mut Object,
            )?,
            is_attacking_check: call.entry.is_attacking_check,
            before: resolve_checker_skill_view(call.entry.before, "before", capture)?,
            after: resolve_checker_skill_view(call.after, "after", capture)?,
            check_return: call.check_return,
        });
    }
    Ok(checker_calls)
}

fn resolve_checker_skill_view(
    view: RawCheckerSkillView,
    side: &str,
    capture: &CaptureState,
) -> Result<CheckedSkill, String> {
    let target = |pointer: usize, field: &str| {
        (pointer != 0)
            .then(|| {
                resolve_checker_actor_ref(pointer, &format!("checker {side} {field}"), capture)
            })
            .transpose()
    };
    Ok(CheckedSkill {
        lock_target: target(view.lock_target, "lock target")?,
        attack_target: target(view.attack_target, "attack target")?,
        skill_state: view.skill_state,
        skill_attack_phase: view.skill_attack_phase.map(str::to_owned),
        attack_time: view.attack_time,
        attack_interval: view.attack_interval,
        perform_count: view.perform_count,
    })
}

fn resolve_checker_actor_ref(
    pointer: usize,
    field: &str,
    capture: &CaptureState,
) -> Result<ObjectRef, String> {
    let reference = object_ref_from_pointer(pointer, capture)
        .ok_or_else(|| format!("{field} is absent from the MCFR world snapshot"))?;
    if matches!(reference.kind, ObjectKind::Unit | ObjectKind::Building) {
        Ok(reference)
    } else {
        Err(format!(
            "{field} resolved to unsupported kind {:?}",
            reference.kind
        ))
    }
}

const fn event(
    subject: Option<ObjectRef>,
    source: Option<ObjectRef>,
    source_team_id: Option<u32>,
    target: Option<ObjectRef>,
    payload: EventPayload,
) -> Event {
    Event {
        subject,
        source,
        source_team_id,
        target,
        payload,
    }
}

pub(crate) fn list_count(api: Api, list: *mut Object, maximum: i32) -> Result<i32, String> {
    if list.is_null() {
        return Err("managed list is null".into());
    }
    let count = invoke_value::<i32>(api, list, "get_Count")?;
    if (0..=maximum).contains(&count) {
        Ok(count)
    } else {
        Err(format!("managed list count {count} exceeds {maximum}"))
    }
}

pub(crate) fn list_item(
    api: Api,
    list: *mut Object,
    mut index: i32,
) -> Result<*mut Object, String> {
    api.invoke(list, "get_Item", &mut [argument(&mut index)])
        .map_err(|error| error.to_string())
}

fn list_i32_item(api: Api, list: *mut Object, mut index: i32) -> Result<i32, String> {
    api.invoke_value(list, "get_Item", &mut [argument(&mut index)])
        .map_err(|error| error.to_string())
}

fn invoke_object(api: Api, object: *mut Object, method: &str) -> Result<*mut Object, String> {
    let value = api
        .call0::<*mut Object>(object, method)
        .map_err(|error| error.to_string())?;
    if value.is_null() {
        Err(format!("{method} returned null"))
    } else {
        Ok(value)
    }
}

fn invoke_value<T: Copy>(api: Api, object: *mut Object, method: &str) -> Result<T, String> {
    api.call0(object, method).map_err(|error| error.to_string())
}

const fn vec3(value: FixedVec3) -> QVec3 {
    QVec3 {
        x: value.x.raw,
        y: value.y.raw,
        z: value.z.raw,
    }
}

fn allocate(next: &mut u64, label: &str) -> Result<u64, String> {
    let id = *next;
    *next = next
        .checked_add(1)
        .ok_or_else(|| format!("{label} identity overflow"))?;
    Ok(id)
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn install_update_hook(api: Api, method: *const MethodInfo) -> Result<(), String> {
    install_inline_hook(
        api,
        method,
        update_hook as *const c_void,
        &ORIGINAL_UPDATE,
        "FightController.Update",
    )
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn install_match_update_hook(api: Api, method: *const MethodInfo) -> Result<(), String> {
    install_inline_hook(
        api,
        method,
        match_update_hook as *const c_void,
        &ORIGINAL_MATCH_UPDATE,
        "MatchClient.Update",
    )
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn install_player_finish_deploy_hook(api: Api, method: *const MethodInfo) -> Result<(), String> {
    install_inline_hook(
        api,
        method,
        player_finish_deploy_hook as *const c_void,
        &ORIGINAL_PLAYER_FINISH_DEPLOY,
        "PlayerController.FinishDeploy",
    )
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn install_post_render_hook(api: Api, method: *const MethodInfo) -> Result<(), String> {
    install_inline_hook(
        api,
        method,
        post_render_hook as *const c_void,
        &ORIGINAL_POST_RENDER,
        "Camera.FireOnPostRender",
    )
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn install_projectile_create_hook(api: Api, method: *const MethodInfo) -> Result<(), String> {
    install_inline_hook(
        api,
        method,
        projectile_create_hook as *const c_void,
        &ORIGINAL_PROJECTILE_CREATE,
        "ProjectileSystem.Create(FightProjectileSkill,...)",
    )
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn install_projectile_add_hook(api: Api, method: *const MethodInfo) -> Result<(), String> {
    install_inline_hook(
        api,
        method,
        projectile_add_hook as *const c_void,
        &ORIGINAL_PROJECTILE_ADD,
        "ProjectileSystem.AddProjectile",
    )
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn install_projectile_destroy_hook(api: Api, method: *const MethodInfo) -> Result<(), String> {
    install_inline_hook(
        api,
        method,
        projectile_destroy_hook as *const c_void,
        &ORIGINAL_PROJECTILE_DESTROY,
        "ProjectileSystem.Destroy",
    )
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn install_damage_perform_hook(api: Api, method: *const MethodInfo) -> Result<(), String> {
    install_inline_hook(
        api,
        method,
        damage_perform_hook as *const c_void,
        &ORIGINAL_DAMAGE_PERFORM,
        "DamagePerformer.Perform",
    )
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn install_fight_actor_reduce_life_hook(api: Api, method: *const MethodInfo) -> Result<(), String> {
    install_inline_hook(
        api,
        method,
        fight_actor_reduce_life_hook as *const c_void,
        &ORIGINAL_FIGHT_ACTOR_REDUCE_LIFE,
        "FightActor.ReduceLife",
    )
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn install_fight_controller_on_actor_hitted_hook(
    api: Api,
    method: *const MethodInfo,
) -> Result<(), String> {
    install_inline_hook(
        api,
        method,
        fight_controller_on_actor_hitted_hook as *const c_void,
        &ORIGINAL_FIGHT_CONTROLLER_ON_ACTOR_HITTED,
        "FightController.OnActorHitted",
    )
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn install_advanced_shield_damage_hook(api: Api, method: *const MethodInfo) -> Result<(), String> {
    install_inline_hook(
        api,
        method,
        advanced_shield_damage_hook as *const c_void,
        &ORIGINAL_ADVANCED_SHIELD_DAMAGE,
        "DamagePerformer.PerformHitAdvancedEndergyShieldEffect",
    )
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn install_fight_mech_on_dead_hook(api: Api, method: *const MethodInfo) -> Result<(), String> {
    install_inline_hook(
        api,
        method,
        fight_mech_on_dead_hook as *const c_void,
        &ORIGINAL_FIGHT_MECH_ON_DEAD,
        "FightMech.OnDead",
    )
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn install_fight_crystal_on_dead_hook(api: Api, method: *const MethodInfo) -> Result<(), String> {
    install_inline_hook(
        api,
        method,
        fight_crystal_on_dead_hook as *const c_void,
        &ORIGINAL_FIGHT_CRYSTAL_ON_DEAD,
        "FightCrystal.OnDead",
    )
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) fn install_inline_hook(
    api: Api,
    method: *const MethodInfo,
    replacement: *const c_void,
    original_slot: &AtomicPtr<c_void>,
    label: &str,
) -> Result<(), String> {
    let target = api
        .method_pointer(method)
        .map_err(|error| error.to_string())?;
    // SAFETY: target points to at least the generated method prologue.
    let actual = unsafe { std::slice::from_raw_parts(target.cast::<u8>(), 16) };
    let (copied, resume) = verify_relocatable_prologue(actual, label)?;
    // SAFETY: anonymous mapping is checked before use.
    let trampoline = unsafe {
        libc::mmap(
            ptr::null_mut(),
            32,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if trampoline == libc::MAP_FAILED {
        return Err(format!("cannot allocate {label} trampoline"));
    }
    // SAFETY: both source and destination are valid for the fixed lengths.
    unsafe { ptr::copy_nonoverlapping(target.cast::<u8>(), trampoline.cast::<u8>(), copied) };
    write_absolute_jump(unsafe { trampoline.cast::<u8>().add(copied) }, unsafe {
        target.cast::<u8>().offset(resume).cast()
    });
    // SAFETY: trampoline is the mapping created above.
    if unsafe { libc::mprotect(trampoline, 32, libc::PROT_READ | libc::PROT_EXEC) } != 0 {
        // SAFETY: mapping belongs to this function after mprotect failure.
        unsafe { libc::munmap(trampoline, 32) };
        return Err(format!("cannot make {label} trampoline executable"));
    }
    // A method that ends in a tail branch within the four instructions is
    // only as long as that branch reaches, and the bytes after it are the next
    // method's.
    let room = copied + 4;
    let jump = if room >= 16 {
        let mut jump = [0_u8; 16];
        write_absolute_jump(jump.as_mut_ptr(), replacement);
        jump.to_vec()
    } else {
        page_jump(target as usize, replacement as usize)
            .ok_or_else(|| format!("{label} is more than 4 GiB from its hook"))?
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect()
    };
    if jump.len() > room {
        return Err(format!(
            "{label} is {room} bytes long, too short for a jump to its hook"
        ));
    }
    set_code_bytes(target, &jump)?;
    original_slot.store(trampoline, Ordering::Release);
    Ok(())
}

/// `ADRP x16`, `ADD x16`, `BR x16`: a jump from `from` to `to` in the 12 bytes
/// a method ending in a tail branch after two instructions leaves, when the
/// two are within 4 GiB of each other.
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
fn page_jump(from: usize, to: usize) -> Option<[u32; 3]> {
    let pages = i64::try_from(to >> 12).ok()? - i64::try_from(from >> 12).ok()?;
    if !(-(1 << 20)..1 << 20).contains(&pages) {
        return None;
    }
    let pages = u32::try_from(pages & 0x1f_ffff).ok()?;
    let page_offset = u32::try_from(to & 0xfff).ok()?;
    Some([
        0x9000_0010 | ((pages & 3) << 29) | ((pages >> 2) << 5),
        0x9100_0210 | (page_offset << 10),
        0xd61f_0200,
    ])
}

/// Whether the four instructions a hook displaces can run from its trampoline,
/// and if so how many bytes the trampoline copies and where, relative to the
/// method, it jumps after them.
///
/// The trampoline executes them at another address and then jumps back through
/// x16, so each must be one of the forms a generated prologue opens with, none
/// of which reads the PC, and none may leave a value in x16 or x17. A method
/// short enough to end within them ends in a tail branch, `B` to another
/// method; the trampoline then copies the instructions before it and jumps to
/// that branch's destination instead. Anything else is refused by name rather than
/// relocated, whatever the build.
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
fn verify_relocatable_prologue(actual: &[u8], label: &str) -> Result<(usize, isize), String> {
    let words = actual
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| u32::from_le_bytes(*word))
        .collect::<Vec<_>>();
    let refuse = || format!("{label} prologue is not relocatable: {}", bytes_hex(actual));
    if words.len() != 4 {
        return Err(refuse());
    }
    for (index, word) in words.into_iter().enumerate() {
        if relocatable_instruction(word) {
            continue;
        }
        if word & 0xfc00_0000 != 0x1400_0000 {
            return Err(refuse());
        }
        // The jump to the hook needs at least three instructions of room.
        if index < 2 {
            return Err(refuse());
        }
        // The branch's 26-bit word offset, sign-extended, from where it stands.
        let at = index * 4;
        let offset = (((word << 6).cast_signed()) >> 6) as isize * 4;
        return Ok((at, at.cast_signed() + offset));
    }
    Ok((16, 16))
}

#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
const fn relocatable_instruction(instruction: u32) -> bool {
    let writes_scratch = matches!(instruction & 0x1f, 16 | 17);
    let base_is_scratch = matches!((instruction >> 5) & 0x1f, 16 | 17);
    // STP of X or D registers, signed offset or pre-index.
    if matches!(instruction >> 22, 0x2a4 | 0x2a6 | 0x1b4 | 0x1b6) {
        return !base_is_scratch;
    }
    // STR of an X or D register, unsigned offset; STR of an X register, pre-index.
    if matches!(instruction & 0xffc0_0000, 0xf900_0000 | 0xfd00_0000)
        || instruction & 0xffe0_0c00 == 0xf800_0c00
    {
        return !base_is_scratch;
    }
    // ADD or SUB immediate on 64-bit registers, MOV (ORR Xd, XZR, Xm), and
    // MOVZ of a W or X register.
    if matches!(instruction >> 23, 0x122 | 0x1a2 | 0x0a5 | 0x1a5)
        || instruction & 0xffe0_ffe0 == 0xaa00_03e0
    {
        return !writes_scratch;
    }
    false
}

#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
fn bytes_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    bytes.iter().fold(
        String::with_capacity(bytes.len() * 2),
        |mut output, byte| {
            let _ = write!(output, "{byte:02x}");
            output
        },
    )
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn write_absolute_jump(destination: *mut u8, target: *const c_void) {
    let load_x16_pc_plus_8 = 0x5800_0050_u32;
    let branch_x16 = 0xd61f_0200_u32;
    // SAFETY: caller provides a writable 16-byte destination.
    unsafe {
        destination
            .cast::<u32>()
            .write_unaligned(load_x16_pc_plus_8);
        destination.add(4).cast::<u32>().write_unaligned(branch_x16);
        destination
            .add(8)
            .cast::<*const c_void>()
            .write_unaligned(target);
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn set_code_bytes(address: *mut c_void, bytes: &[u8]) -> Result<(), String> {
    const VM_PROT_READ: i32 = 1;
    const VM_PROT_WRITE: i32 = 2;
    const VM_PROT_EXECUTE: i32 = 4;
    const VM_PROT_COPY: i32 = 0x10;
    unsafe extern "C" {
        static mach_task_self_: u32;
        fn vm_protect(
            task: u32,
            address: usize,
            size: usize,
            set_maximum: bool,
            new_protection: i32,
        ) -> i32;
        fn sys_icache_invalidate(start: *mut c_void, length: usize);
    }
    // SAFETY: sysconf has no memory-safety preconditions.
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if page_size <= 0 {
        return Err("cannot determine code page size".into());
    }
    let page_size = usize::try_from(page_size).map_err(|_| "invalid page size".to_owned())?;
    let begin = (address as usize) & !(page_size - 1);
    let end = (address as usize + bytes.len() + page_size - 1) & !(page_size - 1);
    // SAFETY: the page range contains the validated generated method target.
    let writable = unsafe {
        vm_protect(
            mach_task_self_,
            begin,
            end - begin,
            false,
            VM_PROT_READ | VM_PROT_WRITE | VM_PROT_COPY,
        )
    };
    if writable != 0 {
        return Err(format!("vm_protect writable failed with {writable}"));
    }
    // SAFETY: page is writable and destination covers bytes.len().
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), address.cast::<u8>(), bytes.len());
        sys_icache_invalidate(address, bytes.len());
        let _ = vm_protect(
            mach_task_self_,
            begin,
            end - begin,
            false,
            VM_PROT_READ | VM_PROT_EXECUTE,
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_only_prologues_relocate_and_pc_relative_ones_do_not() {
        // Prologues the hooked methods have opened with.
        let prologues: [[u8; 16]; 9] = [
            [
                0xff, 0xc3, 0x01, 0xd1, 0xf8, 0x5f, 0x03, 0xa9, 0xf6, 0x57, 0x04, 0xa9, 0xf4, 0x4f,
                0x05, 0xa9,
            ],
            [
                0xf6, 0x57, 0xbd, 0xa9, 0xf4, 0x4f, 0x01, 0xa9, 0xfd, 0x7b, 0x02, 0xa9, 0xfd, 0x83,
                0x00, 0x91,
            ],
            [
                0xf8, 0x5f, 0xbc, 0xa9, 0xf6, 0x57, 0x01, 0xa9, 0xf4, 0x4f, 0x02, 0xa9, 0xfd, 0x7b,
                0x03, 0xa9,
            ],
            [
                0xf4, 0x4f, 0xbe, 0xa9, 0xfd, 0x7b, 0x01, 0xa9, 0xfd, 0x43, 0x00, 0x91, 0xf3, 0x03,
                0x00, 0xaa,
            ],
            [
                0xed, 0x33, 0xb7, 0x6d, 0xeb, 0x2b, 0x01, 0x6d, 0xe9, 0x23, 0x02, 0x6d, 0xfc, 0x6f,
                0x03, 0xa9,
            ],
            [
                0xff, 0xc3, 0x07, 0xd1, 0xfc, 0x6f, 0x19, 0xa9, 0xfa, 0x67, 0x1a, 0xa9, 0xf8, 0x5f,
                0x1b, 0xa9,
            ],
            [
                0xff, 0x03, 0x01, 0xd1, 0xf6, 0x57, 0x01, 0xa9, 0xf4, 0x4f, 0x02, 0xa9, 0xfd, 0x7b,
                0x03, 0xa9,
            ],
            [
                0xff, 0x03, 0x02, 0xd1, 0xfc, 0x6f, 0x02, 0xa9, 0xfa, 0x67, 0x03, 0xa9, 0xf8, 0x5f,
                0x04, 0xa9,
            ],
            [
                0xff, 0x03, 0x01, 0xd1, 0xf6, 0x57, 0x01, 0xa9, 0xf4, 0x4f, 0x02, 0xa9, 0xfd, 0x7b,
                0x03, 0xa9,
            ],
        ];
        for prologue in prologues {
            assert_eq!(
                verify_relocatable_prologue(&prologue, "fixture").unwrap(),
                (16, 16)
            );
        }
        // FightActor.AddLife: ADD x0, x0, #0x18; MOVZ x2, #0; a tail branch
        // 0x89dff words on; and the next method's first instruction.
        let tail = [
            0x00, 0x60, 0x00, 0x91, 0x02, 0x00, 0x80, 0xd2, 0xff, 0x9d, 0x08, 0x14, 0x00, 0x84,
            0x40, 0xf9,
        ];
        assert_eq!(
            verify_relocatable_prologue(&tail, "fixture").unwrap(),
            (8, 8 + 0x89dff * 4)
        );
        assert_eq!(
            page_jump(0x1_0000_1ff0, 0x1_0000_3456),
            Some([0xd000_0010, 0x9111_5a10, 0xd61f_0200])
        );
        assert_eq!(page_jump(0x1000, 0x1_0000_1000), None);
        let stack = 0xd101_03ff_u32.to_le_bytes();
        let with = |word: u32| {
            let mut bytes = [0_u8; 16];
            for (slot, chunk) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *chunk = if slot == 2 { word.to_le_bytes() } else { stack };
            }
            bytes
        };
        // ADRP x8, BL, B.EQ, LDR literal, and a MOV into x16.
        for word in [
            0x9000_0008_u32,
            0x9400_0010,
            0x5400_0040,
            0x5800_0048,
            0xaa00_03f0,
        ] {
            let error = verify_relocatable_prologue(&with(word), "fixture").unwrap_err();
            assert!(error.starts_with("fixture prologue is not relocatable: "));
        }
    }

    fn lifecycle_terrain(id: u64) -> TerrainState {
        TerrainState {
            terrain_id: id,
            team_id: Some(1),
            terrain_type: TerrainType::Oil,
            position: QVec3 {
                x: i64::try_from(id).unwrap(),
                y: 0,
                z: 7,
            },
            radius: 123,
            grid: None,
            remaining_rounds: None,
            logic_lifetime: None,
            applications: Vec::new(),
        }
    }

    #[test]
    fn terrain_lifecycle_emits_births_and_removals_including_fleeting_in_id_order() {
        let birth = |terrain_id| TerrainBirth {
            terrain_id,
            team_id: Some(1),
            terrain_type: TerrainType::Fire,
            position: lifecycle_terrain(terrain_id).position,
            radius: 123,
        };
        let removal = |terrain_id, reason| TerrainRemoval {
            terrain_id,
            position: lifecycle_terrain(terrain_id).position,
            reason,
        };
        let mut capture = CaptureState::default();
        let initial = BTreeSet::from([10, 20, 50]);
        assert!(
            record_terrain_lifecycle(&mut capture, initial, true)
                .unwrap()
                .is_empty()
        );
        assert!(
            capture.traces.is_empty(),
            "initial snapshot is not a creation batch"
        );
        capture.traces.push(NativeTrace::TerrainRemoved {
            terrain_id: 99,
            position: lifecycle_terrain(99).position,
            reason: TerrainRemovedReason::Unknown,
        });
        // Terrain 3 is born and removed in the same tick; terrain 4 survives.
        // Terrains 1 and 2 leave after existing from the initial snapshot.
        let current = BTreeSet::from([50, 70]);
        capture.live_terrain_pointers = current.clone();
        capture.terrain_births = vec![birth(3), birth(4)];
        capture.terrain_removals = vec![
            removal(3, TerrainRemovedReason::GridDepleted),
            removal(2, TerrainRemovedReason::Unknown),
            removal(1, TerrainRemovedReason::TimeExpired),
        ];
        let returned_births =
            record_terrain_lifecycle(&mut capture, current.clone(), false).unwrap();
        assert_eq!(
            returned_births
                .iter()
                .map(|b| b.terrain_id)
                .collect::<Vec<_>>(),
            vec![3, 4]
        );
        let events: Vec<_> = capture
            .traces
            .iter()
            .map(|trace| match trace {
                NativeTrace::TerrainCreated {
                    terrain_id,
                    position,
                    radius,
                    team_id,
                    terrain_type,
                } => {
                    assert_eq!(
                        (*radius, *team_id, *terrain_type),
                        (123, Some(1), TerrainType::Fire)
                    );
                    ("created", *terrain_id, *position)
                }
                NativeTrace::TerrainRemoved {
                    terrain_id,
                    position,
                    ..
                } => ("removed", *terrain_id, *position),
                _ => panic!("unexpected trace"),
            })
            .collect();
        let expected: Vec<_> = [
            ("removed", 99),
            ("created", 3),
            ("created", 4),
            ("removed", 1),
            ("removed", 2),
            ("removed", 3),
        ]
        .into_iter()
        .map(|(kind, id)| (kind, id, lifecycle_terrain(id).position))
        .collect();
        assert_eq!(
            events, expected,
            "existing traces stay in place; creations then removals each sort by ID"
        );
        assert_eq!(capture.live_terrain_pointers, current);
        assert!(
            record_terrain_lifecycle(&mut capture, current, false)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            capture.traces.len(),
            6,
            "unchanged snapshots emit no extra events"
        );
    }

    #[test]
    fn terrain_lifecycle_rejects_live_pointer_mismatch_without_partial_events() {
        for (tracked, current) in [
            (BTreeSet::new(), BTreeSet::from([10])),
            (BTreeSet::from([10]), BTreeSet::new()),
        ] {
            let mut capture = CaptureState {
                live_terrain_pointers: tracked.clone(),
                ..CaptureState::default()
            };
            assert!(record_terrain_lifecycle(&mut capture, current, false).is_err());
            assert!(capture.traces.is_empty());
            assert_eq!(capture.live_terrain_pointers, tracked);
        }
    }

    #[test]
    fn native_unit_indices_allow_stable_gaps_but_not_invalid_identity() {
        assert!(validate_native_indices("unit", &[0, 1, 3, 7]).is_ok());
        assert!(validate_native_indices("construction", &[1, 2, 3]).is_ok());
        assert!(validate_native_indices("unit", &[0, 1, 1]).is_err());
        assert!(validate_native_indices("construction", &[-1, 0]).is_err());
    }

    /// A side's two towers are checked by membership, never by order.
    ///
    /// Blue and red order their two towers oppositely, so the mirrored case
    /// must pass. What must fail is a side that lost a tower, grew one, or
    /// holds the same kind twice, because then a positional level list has
    /// nothing to key.
    #[test]
    fn fixed_towers_are_checked_by_membership_not_by_order() {
        let [energy, research] = crate::operations::FIXED_TOWER_KINDS;
        assert!(holds_each_fixed_tower_once(&[energy, research]));
        assert!(holds_each_fixed_tower_once(&[research, energy]));
        assert!(!holds_each_fixed_tower_once(&[energy, energy]));
        assert!(!holds_each_fixed_tower_once(&[research, research]));
        assert!(!holds_each_fixed_tower_once(&[energy]));
        assert!(!holds_each_fixed_tower_once(&[energy, research, energy]));
        assert!(!holds_each_fixed_tower_once(&[]));
    }

    /// The chain-to-Officer tables mirror the build catalog so a capture
    /// needs no catalog load on Unity's thread.
    ///
    /// A capture recovers an attack or defense enhancement's blueprint from the
    /// Officer the chain hands out, so a drift between the two would export an
    /// enhancement the game never granted. This is the check that they still agree.
    #[test]
    fn enhancement_chains_grant_the_officers_the_shipped_economy_names() {
        let economy =
            mechcore_document::economy::Economy::embedded().expect("the shipped economy loads");
        for (chain, granted) in [
            ([4, 401], ATTACK_ENHANCEMENT_OFFICERS),
            ([5, 501], DEFENSE_ENHANCEMENT_OFFICERS),
        ] {
            for (blueprint, officer) in chain.into_iter().zip(granted) {
                assert_eq!(
                    economy.blueprint_officer(blueprint),
                    Some(officer),
                    "blueprint {blueprint} grants officer {officer}"
                );
            }
            assert_eq!(economy.blueprint_successor(chain[0]), Some(chain[1]));
        }
    }

    /// A level of `0` names no Officer, and neither does a level past the chain.
    #[test]
    fn an_enhancement_level_names_at_most_one_officer() {
        let officer = |level: i32| {
            usize::try_from(level)
                .ok()
                .and_then(|level| level.checked_sub(1))
                .and_then(|index| ATTACK_ENHANCEMENT_OFFICERS.get(index))
                .copied()
        };
        assert_eq!(officer(0), None);
        assert_eq!(officer(1), Some(ATTACK_ENHANCEMENT_OFFICERS[0]));
        assert_eq!(officer(2), Some(ATTACK_ENHANCEMENT_OFFICERS[1]));
        assert_eq!(officer(3), None);
        assert_eq!(officer(-1), None);
    }

    #[test]
    fn research_blueprint_chain_decodes_replaced_native_slots() {
        assert_eq!(decode_blueprint_level(Some(false), None, "attack"), Ok(0));
        assert_eq!(decode_blueprint_level(None, Some(false), "attack"), Ok(1));
        assert_eq!(decode_blueprint_level(None, Some(true), "attack"), Ok(2));
        assert!(decode_blueprint_level(Some(true), None, "attack").is_err());
        assert!(decode_blueprint_level(Some(false), Some(false), "attack").is_err());
    }

    #[test]
    fn native_hit_damage_info_layout_matches_the_build() {
        assert_eq!(std::mem::size_of::<NativeHitDamageInfo>(), 0x50);
        assert_eq!(std::mem::align_of::<NativeHitDamageInfo>(), 8);
        assert_eq!(std::mem::offset_of!(NativeHitDamageInfo, source_team), 0x00);
        assert_eq!(
            std::mem::offset_of!(NativeHitDamageInfo, source_skill_owner),
            0x08
        );
        assert_eq!(
            std::mem::offset_of!(NativeHitDamageInfo, target_actor),
            0x10
        );
        assert_eq!(std::mem::offset_of!(NativeHitDamageInfo, damage), 0x20);
        assert_eq!(std::mem::offset_of!(NativeHitDamageInfo, damage_real), 0x24);
        assert_eq!(std::mem::offset_of!(NativeHitDamageInfo, hit_point), 0x28);
        assert_eq!(
            std::mem::offset_of!(NativeHitDamageInfo, damage_provider),
            0x48
        );
    }

    #[test]
    fn native_terrain_grid_columns_are_transposed_to_canonical_rows() {
        assert_eq!(
            terrain_grid_rows_from_native_columns(&[0x8000_0000, 0xc000_0000, 0], 2, 2).unwrap(),
            vec![0b11, 0b10]
        );
        assert!(terrain_grid_rows_from_native_columns(&[0x2000_0000], 1, 2).is_err());
    }

    fn unit(id: u64, team: u32, formation: u64) -> LiveUnitState {
        LiveUnitState {
            production_lines: Vec::new(),
            siege_elapsed: None,
            unit_id: id,
            team_id: team,
            original_team_id: team,
            formation_id: Some(formation),
            unit_type_id: 2,
            domain: Domain::Ground,
            position: QVec3 {
                x: i64::from(team) * 1_000,
                y: 0,
                z: 0,
            },
            body_rotation: 0,
            turret_rotation: None,
            velocity: QPlanar { x: 0, z: 0 },
            motion_state: MotionState::Idle,
            mech_lock_target: None,
            collision_radius: 100,
            life: GaugeI32 {
                current: 10,
                maximum: 10,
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
            move_speed: 0,
            skills: Vec::new(),
            control: None,
            rebirth_count: 0,
        }
    }

    fn building(id: u64) -> BuildingState {
        BuildingState {
            building_id: id,
            team_id: 1,
            building_type_id: 1,
            position: QVec3 { x: 0, y: 0, z: 0 },
            bounds_width: 1_000,
            bounds_height: 1_000,
            life: GaugeI32 {
                current: 10,
                maximum: 10,
            },
            available: true,
            targetable: true,
            collision_enabled: true,
            skill: None,
        }
    }

    #[test]
    fn layout_shields_include_inactive_carry_over_without_release_records() {
        let placement = |kind: &str, index, x, y| ContraptionPlacement {
            type_name: kind.into(),
            index,
            position: Position { x, y },
        };
        let shields = vec![
            layout_test_shield(1, 215, 86, None),
            layout_test_shield(2, -230, 120, Some(0)),
            layout_test_shield(3, 106, 103, Some(1)),
        ];
        let indices = BTreeMap::from([(1_usize, 4_i32), (2, 5), (3, 6)]);
        let (layout, airdrops) =
            layout_shield_placements(shields, 1, 40_000, None, &indices).unwrap();
        assert_eq!(airdrops.as_slice(), []);
        assert_eq!(
            layout,
            vec![
                placement("shield", 4, -215, -86),
                placement("shield", 5, 230, -120),
                placement("shield", 6, -106, -103),
            ]
        );
        let (inherited_only, _) = layout_shield_placements(
            vec![layout_test_shield(1, 215, 86, None)],
            1,
            40_000,
            None,
            &indices,
        )
        .unwrap();
        assert_eq!(inherited_only, vec![placement("shield", 4, -215, -86)]);

        // A live contraption shield with no release record has no identity.
        assert!(
            layout_shield_placements(
                vec![layout_test_shield(9, 215, 86, None)],
                1,
                40_000,
                None,
                &indices,
            )
            .is_err()
        );
    }

    #[test]
    fn layout_shields_split_airdrops_out_of_the_contraption_list() {
        let mut airdrop = layout_test_shield(2, 300, -20, None);
        airdrop.state.source_kind = ShieldSourceKind::CommanderSkill;
        airdrop.state.radius = 100 * FIXED_ONE_RAW;
        airdrop.state.energy.maximum = 90_000;
        let defaults = Some((100 * FIXED_ONE_RAW, 90_000));
        // Only the contraption shield needs a record: the airdrop belongs to the
        // commander-skill recorder.
        let indices = BTreeMap::from([(1_usize, 3_i32)]);
        let (placements, airdrops) = layout_shield_placements(
            vec![layout_test_shield(1, 215, 86, Some(1)), airdrop.clone()],
            1,
            40_000,
            defaults,
            &indices,
        )
        .unwrap();
        assert_eq!(
            placements
                .iter()
                .map(|placement| (placement.index, placement.position.x, placement.position.y))
                .collect::<Vec<_>>(),
            [(3, -215, -86)]
        );
        assert_eq!(airdrops, vec![Position { x: -300, y: 20 }]);
        assert!(
            layout_shield_placements(vec![airdrop.clone()], 1, 40_000, None, &indices).is_err()
        );
        airdrop.state.round_policy = ShieldRoundPolicy::RetainState;
        assert!(layout_shield_placements(vec![airdrop], 1, 40_000, defaults, &indices).is_err());
    }

    #[test]
    fn layout_shields_reject_unrepresentable_energy_and_fractional_center() {
        let mut shield = layout_test_shield(1, 215, 86, None);
        shield.state.energy.maximum = 80_000;
        assert!(
            layout_shield_placements(
                vec![shield],
                1,
                40_000,
                None,
                &BTreeMap::from([(1_usize, 0_i32)])
            )
            .is_err()
        );
        let mut shield = layout_test_shield(1, 215, 86, None);
        shield.state.position.x += 1;
        assert!(
            layout_shield_placements(
                vec![shield],
                1,
                40_000,
                None,
                &BTreeMap::from([(1_usize, 0_i32)])
            )
            .is_err()
        );
    }

    #[test]
    fn live_contraption_positions_share_exact_side_local_conversion() {
        for kind in ["shield", "missile", "interceptor"] {
            let position = QVec3 {
                x: 215 * FIXED_ONE_RAW,
                y: 0,
                z: 86 * FIXED_ONE_RAW,
            };
            let blue = layout_contraption_position(kind, 0, position, 0).unwrap();
            let red = layout_contraption_position(kind, 0, position, 1).unwrap();
            assert_eq!((blue.position.x, blue.position.y), (215, 86));
            assert_eq!((red.position.x, red.position.y), (-215, -86));
            assert_eq!(red.type_name, kind);
            assert!(
                layout_contraption_position(
                    kind,
                    0,
                    QVec3 {
                        x: position.x + 1,
                        ..position
                    },
                    1
                )
                .is_err()
            );
            let elevated = QVec3 {
                y: FIXED_ONE_RAW,
                ..position
            };
            assert_eq!(
                layout_contraption_position(kind, 0, elevated, 1).is_ok(),
                kind != "shield"
            );
        }
    }

    #[test]
    fn initial_shield_ids_use_s1_active_order_and_then_remain_stable() {
        let mut replay = shield_identity_test_capture(&[10, 20, 30]);
        let mut training = shield_identity_test_capture(&[20, 30, 10]);
        let current = vec![
            layout_test_shield(10, 215, 86, Some(2)),
            layout_test_shield(20, -230, 120, Some(0)),
            layout_test_shield(30, 106, 103, Some(1)),
        ];
        finalize_initial_shield_ids(&mut replay, &current).unwrap();
        finalize_initial_shield_ids(&mut training, &current).unwrap();
        assert_eq!(replay.shield_ids, training.shield_ids);
        assert_eq!(
            replay.shield_ids,
            BTreeMap::from([(10, 3), (20, 1), (30, 2)])
        );
        assert_eq!(replay.next_shield_id, 4);
        assert!(
            replay
                .shield_last_states
                .iter()
                .all(|(pointer, state)| { state.shield_id == replay.shield_ids[pointer] })
        );
        // Later reactivation/order changes must not renumber any existing shield.
        let reordered = vec![layout_test_shield(10, 215, 86, Some(0))];
        finalize_initial_shield_ids(&mut replay, &reordered).unwrap();
        assert_eq!(replay.shield_ids, training.shield_ids);
        let new_id = allocate(&mut replay.next_shield_id, "shield").unwrap();
        assert_eq!(new_id, 4);
        replay.reset_session();
        assert!(!replay.shield_ids_finalized);
        assert!(replay.shield_ids.is_empty());
    }

    #[test]
    fn initial_shield_ids_remap_e1_caches_and_first_tick_removed_objects() {
        let mut capture = shield_identity_test_capture(&[10, 20, 30]);
        let shield = |id| ObjectRef::new(ObjectKind::Shield, id);
        let unit = ObjectRef::new(ObjectKind::Unit, 1);
        // A removed blue shield must follow all S(1) rows, including red rows,
        // so the persisted initial namespace remains contiguous from one.
        capture.shield_last_states.get_mut(&10).unwrap().team_id = 0;
        capture.object_teams.insert(shield(1), 0);
        capture.unit_ids.insert(100, 1);
        capture.object_teams.insert(unit, 0);
        capture.pending_projectile_absorptions.insert(8, shield(1));
        capture.last_damage_sources.insert(
            unit,
            DamageAttribution {
                source: Some(provenance::Cause::Known(shield(1))),
                source_team_id: Some(1),
            },
        );
        capture.traces = vec![
            NativeTrace::Damage {
                source: Some(provenance::Cause::Known(unit)),
                source_team_id: Some(0),
                target: shield(1),
                amount: 100,
                projectile: None,
                skill_slot: None,
            },
            NativeTrace::ProjectileRemoved {
                projectile_id: 8,
                owner: 100,
                target: 10,
                position: QVec3 { x: 0, y: 0, z: 0 },
                intercepted: false,
                absorbed_by: Some(shield(1)),
                absorbed_by_pointer: None,
            },
            NativeTrace::ShieldDestroyed {
                shield_id: 1,
                position: QVec3 { x: 0, y: 0, z: 0 },
                reason: ShieldDestroyedReason::EnergyDepleted,
            },
            NativeTrace::ShieldCreated {
                shield_id: 2,
                team_id: 1,
                source_kind: ShieldSourceKind::SpawnedTemporary,
                position: QVec3 { x: 0, y: 0, z: 0 },
            },
            NativeTrace::UnitDied {
                reason: UnitDeathReason::Combat,
                unit_id: 1,
                position: QVec3 { x: 0, y: 0, z: 0 },
                source: Some(provenance::Cause::Known(shield(1))),
                source_team_id: Some(1),
            },
        ];
        // Pointer 10 disappeared during E(1); its ID and event references still exist.
        let mut blue = layout_test_shield(40, 5, -90, Some(0));
        blue.state.team_id = 0;
        finalize_initial_shield_ids(
            &mut capture,
            &[
                layout_test_shield(20, -230, 120, Some(0)),
                layout_test_shield(30, 106, 103, Some(1)),
                blue,
            ],
        )
        .unwrap();
        assert_eq!(
            capture.shield_ids,
            BTreeMap::from([(10, 4), (20, 2), (30, 3), (40, 1)])
        );
        assert_eq!(capture.shield_last_states[&10].shield_id, 4);
        assert_eq!(capture.object_teams[&shield(4)], 0);
        assert_eq!(capture.object_teams[&unit], 0);
        assert_eq!(capture.pending_projectile_absorptions[&8], shield(4));
        assert_eq!(
            capture.last_damage_sources[&unit].source,
            Some(provenance::Cause::Known(shield(4)))
        );
        capture
            .provenance
            .identities
            .shields
            .push(mechcore_mcfr::ShieldIdentity {
                initial_max_energy: None,
                shield_id: 2,
                team_id: 1,
                source: mechcore_mcfr::ShieldOrigin::SpawnedTemporary { owner: unit },
            });
        let events = transition_events(&capture.traces, &capture).unwrap().events;
        assert_eq!(events[0].target, Some(shield(4)));
        assert_eq!(events[1].target, Some(shield(4)));
        assert!(
            matches!(events[1].payload, EventPayload::ProjectileRemoved {
            absorbed_by: Some(reference), ..
        } if reference == shield(4))
        );
        assert_eq!(events[2].subject, Some(shield(4)));
        assert_eq!(events[3].subject, Some(shield(2)));
        assert_eq!(events[4].source, Some(shield(4)));
    }

    #[test]
    fn fleeting_shield_lifecycle_resolves_damage_and_absorption_without_a_state_row() {
        let mut capture = shield_identity_test_capture(&[0x3000]);
        capture.unit_ids.insert(0x9000, 1);
        capture.unit_ids.insert(0x9001, 2);
        for (pointer, x) in [(0x2000, 10), (0x1000, 20)] {
            let position = QVec3 { x, y: 0, z: 0 };
            capture.shield_births.push(ShieldBirth {
                pointer,
                team_id: 1,
                source_kind: ShieldSourceKind::SpawnedTemporary,
                position,
                destroyed_position: Some(position),
            });
            capture
                .shield_removal_reasons
                .insert(pointer, ShieldDestroyedReason::EnergyDepleted);
        }
        capture.traces = vec![
            NativeTrace::DamageUnresolved {
                source: Some(provenance::Cause::Known(ObjectRef::new(
                    ObjectKind::Unit,
                    1,
                ))),
                source_team_id: Some(0),
                target: 0x2000,
                amount: 2000,
                projectile: Some(ObjectRef::new(ObjectKind::Projectile, 12)),
                skill_slot: Some(0),
            },
            NativeTrace::ProjectileRemoved {
                projectile_id: 12,
                owner: 0x9000,
                target: 0x9001,
                position: QVec3 { x: 10, y: 0, z: 0 },
                intercepted: false,
                absorbed_by: None,
                absorbed_by_pointer: Some(0x2000),
            },
        ];
        trace_shield_membership(&mut capture, &BTreeSet::from([0x3000])).unwrap();
        assert_eq!(capture.shield_ids[&0x2000], 2);
        assert_eq!(capture.shield_ids[&0x1000], 3);
        assert!(!capture.shield_last_states.contains_key(&0x2000));
        for shield_id in [2, 3] {
            capture
                .provenance
                .identities
                .shields
                .push(mechcore_mcfr::ShieldIdentity {
                    initial_max_energy: None,
                    shield_id,
                    team_id: 1,
                    source: mechcore_mcfr::ShieldOrigin::SpawnedTemporary {
                        owner: ObjectRef::new(ObjectKind::Unit, 2),
                    },
                });
        }
        let events = transition_events(&capture.traces, &capture).unwrap().events;
        assert_eq!(
            events[0].target,
            Some(ObjectRef::new(ObjectKind::Shield, 2))
        );
        assert!(matches!(
            events[1].payload,
            EventPayload::ProjectileRemoved {
                absorbed_by: Some(ObjectRef {
                    kind: ObjectKind::Shield,
                    id: 2
                }),
                ..
            }
        ));
        assert_eq!(
            events[2..]
                .iter()
                .map(|event| event.subject.unwrap().id)
                .collect::<Vec<_>>(),
            [2, 3, 2, 3]
        );
        assert!(matches!(
            events[2].payload,
            EventPayload::ShieldCreated { .. }
        ));
        assert!(matches!(
            events[4].payload,
            EventPayload::ShieldDestroyed { .. }
        ));
        assert!(capture.shield_births.is_empty());
        assert_eq!(events[2].source, Some(ObjectRef::new(ObjectKind::Unit, 2)));
        assert_eq!(events[4].source, events[0].source);
    }

    #[test]
    fn a_shield_birth_seen_at_the_boundary_keeps_snapshot_membership_and_numbering() {
        let mut capture = shield_identity_test_capture(&[20]);
        let mut state = layout_test_shield(10, 222, 90, Some(1)).state;
        state.shield_id = allocate(&mut capture.next_shield_id, "shield").unwrap();
        let position = state.position;
        capture.shield_ids.insert(10, state.shield_id);
        capture.shield_last_states.insert(10, state);
        capture.shield_births.push(ShieldBirth {
            pointer: 10,
            team_id: 1,
            source_kind: ShieldSourceKind::Contraption,
            position: QVec3 { x: 111, y: 0, z: 0 },
            destroyed_position: None,
        });
        trace_shield_membership(&mut capture, &BTreeSet::from([20, 10])).unwrap();
        assert_eq!(capture.shield_ids[&10], 2);
        assert_eq!(capture.traces.len(), 1);
        assert!(matches!(capture.traces[0], NativeTrace::ShieldCreated {
            shield_id: 2, position: actual, ..
        } if actual == position));
    }

    #[test]
    fn shields_that_join_or_leave_together_are_traced_in_identity_order() {
        // The allocator is free to put the later shield at the lower address.
        let mut capture = shield_identity_test_capture(&[0x2000, 0x1000]);
        let traced = |capture: &CaptureState| {
            capture
                .traces
                .iter()
                .map(|trace| match trace {
                    NativeTrace::ShieldCreated { shield_id, .. } => ("created", *shield_id),
                    NativeTrace::ShieldDestroyed { shield_id, .. } => ("destroyed", *shield_id),
                    _ => panic!("only shield traces are expected"),
                })
                .collect::<Vec<_>>()
        };
        let standing = std::mem::take(&mut capture.live_shield_pointers);
        trace_shield_membership(&mut capture, &standing).unwrap();
        assert_eq!(traced(&capture), [("created", 1), ("created", 2)]);

        capture.traces.clear();
        capture.live_shield_pointers = standing;
        trace_shield_membership(&mut capture, &BTreeSet::new()).unwrap();
        assert_eq!(traced(&capture), [("destroyed", 1), ("destroyed", 2)]);
    }

    #[test]
    fn initial_inactive_shields_use_deterministic_keys_and_reject_ambiguity() {
        let mut left = CaptureState::default();
        left.reset_session();
        let mut right = CaptureState::default();
        right.reset_session();
        let current = vec![
            layout_test_shield(10, 20, 90, None),
            layout_test_shield(20, -20, 90, None),
        ];
        finalize_initial_shield_ids(&mut left, &current).unwrap();
        let reversed = vec![
            layout_test_shield(20, -20, 90, None),
            layout_test_shield(10, 20, 90, None),
        ];
        finalize_initial_shield_ids(&mut right, &reversed).unwrap();
        assert_eq!(left.shield_ids, right.shield_ids);
        assert_eq!(left.shield_ids[&20], 1);
        right.reset_session();
        assert!(
            finalize_initial_shield_ids(
                &mut right,
                &[
                    layout_test_shield(10, 20, 90, None),
                    layout_test_shield(20, 20, 90, None),
                ]
            )
            .unwrap_err()
            .contains("indistinguishable")
        );
        right.reset_session();
        assert!(
            finalize_initial_shield_ids(
                &mut right,
                &[
                    layout_test_shield(10, 20, 90, Some(0)),
                    layout_test_shield(20, -20, 90, Some(0)),
                ]
            )
            .unwrap_err()
            .contains("duplicate initial shield active order")
        );
    }

    fn shield_identity_test_capture(pointers: &[usize]) -> CaptureState {
        let mut capture = CaptureState::default();
        capture.reset_session();
        for &pointer in pointers {
            let mut shield =
                layout_test_shield(pointer, i64::try_from(pointer).unwrap(), 90, Some(0)).state;
            shield.shield_id = allocate(&mut capture.next_shield_id, "shield").unwrap();
            capture.shield_ids.insert(pointer, shield.shield_id);
            capture
                .object_teams
                .insert(ObjectRef::new(ObjectKind::Shield, shield.shield_id), 1);
            capture.shield_last_states.insert(pointer, shield);
            capture.live_shield_pointers.insert(pointer);
        }
        capture
    }

    fn layout_test_shield(pointer: usize, x: i64, z: i64, active_order: Option<u32>) -> RawShield {
        RawShield {
            pointer,
            owner: 0,
            state: ShieldState {
                shield_id: 0,
                controller: None,
                team_id: 1,
                source_kind: ShieldSourceKind::Contraption,
                owner: None,
                position: QVec3 {
                    x: x * FIXED_ONE_RAW,
                    y: 0,
                    z: z * FIXED_ONE_RAW,
                },
                radius: 70 * FIXED_ONE_RAW,
                energy: GaugeI32 {
                    current: if active_order.is_some() { 40_000 } else { 0 },
                    maximum: 40_000,
                },
                round_policy: ShieldRoundPolicy::ResetToMax,
                active: active_order.is_some(),
                active_order,
            },
        }
    }

    #[test]
    fn building_ids_ignore_native_enumeration_and_pointer_order() {
        let ordered = |order: [usize; 4]| {
            let mut rows = order
                .into_iter()
                .map(|id| {
                    let mut state = building(0);
                    state.team_id = match id {
                        3 => 0,
                        _ => 1,
                    };
                    state.building_type_id = if id == 2 { 2 } else { 1 };
                    state.position.x = i64::try_from(id).unwrap();
                    RawBuilding {
                        pointer: 100 - id,
                        state,
                        skill_lock: 0,
                    }
                })
                .collect::<Vec<_>>();
            sort_buildings(&mut rows).unwrap();
            rows.into_iter()
                .map(|row| row.state.position.x)
                .collect::<Vec<_>>()
        };
        assert_eq!(ordered([0, 1, 2, 3]), vec![3, 0, 1, 2]);
        assert_eq!(ordered([2, 3, 1, 0]), vec![3, 0, 1, 2]);
        let mut duplicate = [
            RawBuilding {
                pointer: 1,
                state: building(0),
                skill_lock: 0,
            },
            RawBuilding {
                pointer: 2,
                state: building(0),
                skill_lock: 0,
            },
        ];
        assert!(
            sort_buildings(&mut duplicate)
                .unwrap_err()
                .contains("ambiguous building identity")
        );
    }

    #[test]
    fn channels_combine_freely_and_are_off_by_default() {
        use mechcore_mcfr::InstrumentRow as _;

        assert_eq!(CaptureState::default().instruments, Instruments::default());
        let all = Instruments::of(&InstrumentChannel::ALL);
        assert!(all.target_refs && all.skill_attackable_checker && all.target.any());
        assert!(all.target.search && all.target.candidate);
        assert!(all.rvo.solve && all.rvo.neighbour && all.rvo.vo);
        let one = Instruments::of(&[InstrumentChannel::TargetSearch]);
        assert!(one.target.search && !one.target.candidate && !one.target_refs);
        assert!(!one.skill_attackable_checker && !one.rvo.any());
        // A channel is asked for by the name its rows are stored under.
        assert_eq!(InstrumentChannel::TargetRefs.as_str(), TargetRefs::CHANNEL);
        assert_eq!(
            InstrumentChannel::SkillAttackableChecker.as_str(),
            SkillAttackableCheck::CHANNEL
        );
        assert_eq!(
            InstrumentChannel::TargetSearch.as_str(),
            TargetSearch::CHANNEL
        );
        assert_eq!(
            InstrumentChannel::TargetCandidate.as_str(),
            TargetCandidate::CHANNEL
        );
        assert_eq!(InstrumentChannel::RvoSolve.as_str(), RvoSolve::CHANNEL);
        assert_eq!(
            InstrumentChannel::RvoNeighbour.as_str(),
            RvoNeighbour::CHANNEL
        );
        assert_eq!(InstrumentChannel::RvoVo.as_str(), RvoVo::CHANNEL);
        let rvo = Instruments::of(&[InstrumentChannel::RvoNeighbour]).rvo;
        assert!(rvo.neighbour && !rvo.solve && !rvo.vo && rvo.any());
        assert!(!Instruments::default().rvo.any());

        let unavailable = Metadata {
            checker_error: Some("hook refused".into()),
            selector_error: Some("forced selector hook failure".into()),
            ..Metadata::default()
        };
        let others = Instruments::of(&[InstrumentChannel::TargetRefs]);
        assert!(validate_checker_availability(others, &unavailable).is_ok());
        assert!(validate_target_availability(others, &unavailable).is_ok());
        let error = validate_checker_availability(all, &unavailable).unwrap_err();
        assert!(error.contains("skill_attackable_checker is unavailable: hook refused"));
        let error = validate_target_availability(all, &unavailable).unwrap_err();
        assert!(error.contains("channels are unavailable: forced selector hook failure"));

        let available = Metadata {
            checker: Some(CheckerMetadata {
                checker_skill: 1,
                skill_owner: 2,
            }),
            ..Metadata::default()
        };
        assert!(validate_checker_availability(all, &available).is_ok());
        assert!(validate_checker_availability(others, &available).is_ok());
    }

    /// A summon is created ticks before it joins the fight's actors: its
    /// number is kept for the snapshot that first holds
    /// it; one created and killed within a tick keeps its unit identity too.
    #[test]
    fn a_unit_created_outside_the_snapshot_keeps_its_number_until_it_appears() {
        let created = |unit| NativeTrace::UnitCreated {
            unit,
            team_id: 0,
            unit_type_id: 5,
            origin: provenance::Birth::Summon(1),
            level: 1,
            position: QVec3 { x: 0, y: 0, z: 0 },
        };
        let mut capture = CaptureState {
            next_unit_id: 3,
            next_formation_id: 3,
            object_teams: BTreeMap::from([(ObjectRef::new(ObjectKind::Unit, 3), 1)]),
            traces: vec![
                created(33),
                created(44),
                NativeTrace::UnitDiedUnresolved {
                    reason: UnitDeathReason::Combat,
                    unit: 44,
                    position: QVec3 { x: 0, y: 0, z: 0 },
                    source: None,
                    source_team_id: None,
                },
            ],
            ..CaptureState::default()
        };
        provenance::births(&mut capture).unwrap();
        assert_eq!(capture.unit_ids.get(&33), Some(&3));
        assert_eq!(capture.unit_ids.get(&44), Some(&4));
        assert_eq!(capture.provenance.identities.units.len(), 2);
        assert!(capture.formation_ids.is_empty());
        assert_eq!(
            capture.object_teams[&ObjectRef::new(ObjectKind::Unit, 3)],
            1
        );
        assert_eq!(
            capture.object_teams[&ObjectRef::new(ObjectKind::Unit, 4)],
            0
        );
    }

    #[test]
    fn deployment_rejects_a_tie_but_combat_uses_creation_order() {
        let raw = |pointer| RawUnit {
            pointer,
            formation: 0,
            mech_lock_target: 0,
            skill_targets: vec![],
            buff_sources: vec![],
            target_refs: None,
            poses: vec![],
            state: unit(0, 0, 0),
        };
        let mut units = [raw(10), raw(20)];
        let mut capture = CaptureState::default();
        assert!(provenance::order_units(&capture, &mut units, true).is_err());
        assert!(provenance::order_units(&capture, &mut units, false).is_err());
        for pointer in [20, 10] {
            capture.traces.push(NativeTrace::UnitCreated {
                unit: pointer,
                team_id: 0,
                unit_type_id: 2,
                level: 1,
                origin: provenance::Birth::Summon(1),
                position: QVec3 { x: 0, y: 0, z: 0 },
            });
        }
        provenance::order_units(&capture, &mut units, false).unwrap();
        assert_eq!(units[0].pointer, 20);
        assert_eq!(units[1].pointer, 10);
        units[1].state.position.z = -1;
        provenance::order_units(&capture, &mut units, true).unwrap();
        assert_eq!(units[0].pointer, 10);
    }

    #[test]
    fn self_buff_nested_in_fire_has_its_own_actor_but_ownerless_buffs_inherit_the_effect() {
        let mut capture = CaptureState::default();
        capture.unit_ids.insert(11, 1);
        let terrain = ObjectRef::new(ObjectKind::Terrain, 51);
        let apply = |source| NativeTrace::BuffApplied {
            applied_by: Some(provenance::Cause::Known(terrain)),
            target: 11,
            source,
            source_team_id: Some(0),
            buff_id: 7020,
            duration: 400,
        };
        let events = transition_events(&[apply(11), apply(0)], &capture)
            .unwrap()
            .events;
        assert_eq!(events[0].source, Some(ObjectRef::new(ObjectKind::Unit, 1)));
        assert_eq!(events[1].source, Some(terrain));
        assert_eq!(events[0].source_team_id, Some(0));
    }

    #[test]
    fn acid_periodic_damage_keeps_its_first_terrain_across_a_reset_and_pointer_reuse() {
        use provenance::Cause;
        let mut capture = CaptureState::default();
        capture.terrain_ids.insert(42, 3);
        let apply = |state: &mut CaptureState, reset, actor| {
            state
                .provenance
                .buff_applied(100, reset, actor, Some(Cause::Pending(42)));
        };
        apply(&mut capture, false, 0);
        provenance::terrains(&mut capture, &[]).unwrap();
        capture.terrain_ids.insert(42, 4);
        apply(&mut capture, true, 0);
        provenance::terrains(&mut capture, &[]).unwrap();
        assert_eq!(
            capture.provenance.buff_effects[&100],
            Cause::Known(ObjectRef::new(ObjectKind::Terrain, 3))
        );
        capture.provenance.buff_effects.remove(&100);
        apply(&mut capture, false, 11);
        apply(&mut capture, true, 0);
        assert!(!capture.provenance.buff_effects.contains_key(&100));
        apply(&mut capture, false, 0);
        provenance::terrains(&mut capture, &[]).unwrap();
        assert_eq!(
            capture.provenance.buff_effects[&100],
            Cause::Known(ObjectRef::new(ObjectKind::Terrain, 4))
        );
    }

    #[test]
    fn scripted_death_is_never_attributed_to_the_units_previous_attacker() {
        let attacker = DamageAttribution {
            source: Some(provenance::Cause::Known(ObjectRef::new(
                ObjectKind::Unit,
                1,
            ))),
            source_team_id: Some(0),
        };
        let cause = DamageAttribution {
            source: Some(provenance::Cause::Known(ObjectRef::new(
                ObjectKind::Unit,
                7,
            ))),
            source_team_id: Some(1),
        };
        for (death, expected) in [
            (
                causes::Death::Dominion(cause),
                UnitDeathReason::DominionCore,
            ),
            (causes::Death::Suicide(cause), UnitDeathReason::Suicide),
        ] {
            let (reason, attributed) = causes::unit_death(Some(death), attacker);
            assert_eq!(reason, expected);
            assert_eq!(attributed.source, cause.source);
            assert_eq!(attributed.source_team_id, Some(1));
        }
        let (_, attributed) = causes::unit_death(Some(causes::Death::TeamDefeated), attacker);
        assert_eq!(attributed.source, None);
        assert_eq!(attributed.source_team_id, None);
    }

    #[test]
    fn only_unobserved_summons_require_native_max_life() {
        let mut state = CaptureState {
            next_unit_id: 1,
            ..CaptureState::default()
        };
        for (pointer, maximum) in [(444, 123), (333, 456)] {
            state.provenance.summoned_life.insert(pointer, maximum);
            state.traces.push(NativeTrace::UnitCreated {
                unit: pointer,
                team_id: 0,
                unit_type_id: 2,
                level: 1,
                origin: provenance::Birth::Summon(1),
                position: QVec3 { x: 0, y: 0, z: 0 },
            });
        }
        provenance::summon_landed(&mut state, 444, 234).unwrap();
        provenance::births(&mut state).unwrap();
        provenance::sampled_units(&mut state, &[]).unwrap();
        provenance::summon_landed(&mut state, 333, 567).unwrap();
        assert_eq!(
            state.provenance.identities.units[0].initial_max_life,
            Some(234)
        );
        let mut appeared = unit(1, 0, 0);
        appeared.formation_id = None;
        provenance::sampled_units(&mut state, &[appeared]).unwrap();
        assert_eq!(state.provenance.identities.units[0].initial_max_life, None);
        assert_eq!(
            state.provenance.identities.units[1].initial_max_life,
            Some(567)
        );
    }

    #[test]
    fn deployed_shield_lost_before_the_first_snapshot_keeps_maximum() {
        let mut state = CaptureState::default();
        for (ptr, id) in [(11, 1), (22, 2)] {
            state.shield_ids.insert(ptr, id);
            state
                .object_teams
                .insert(ObjectRef::new(ObjectKind::Shield, id), 0);
            let mut shield = layout_test_shield(ptr, 0, 0, Some(0)).state;
            shield.shield_id = id;
            shield.team_id = 0;
            state.shield_last_states.insert(ptr, shield);
            state.provenance.shields.insert(
                ptr,
                provenance::ShieldSource::Bound(mechcore_mcfr::ShieldOrigin::Contraption {
                    contraption_index: 0,
                }),
            );
        }
        state.retired_shield_pointers.insert(22);
        provenance::shields(&mut state).unwrap();
        assert_eq!(
            state.provenance.identities.shields[0].initial_max_energy,
            None
        );
        assert_eq!(
            state.provenance.identities.shields[1].initial_max_energy,
            Some(40_000)
        );
    }

    fn marksman_deployment() -> (WorldSnapshot, Identities) {
        let formations: Vec<_> = (0..2)
            .map(|team_id| mechcore_mcfr::FormationState {
                team_id,
                formation_id: u64::from(team_id) + 1,
                experience: 0,
                max_experience: 650 << 32,
            })
            .collect();
        let mut identities = Identities::default();
        for formation in &formations {
            let team_id = formation.team_id;
            let id = formation.formation_id;
            identities
                .formations
                .push(mechcore_mcfr::FormationIdentity {
                    team_id,
                    formation_id: id,
                    unit_type_id: 2,
                    level: 1,
                    name: "marksman".to_owned(),
                    members: vec![id],
                    placement_index: 0,
                });
            identities.units.push(mechcore_mcfr::UnitIdentity {
                initial_max_life: None,
                original_team_id: team_id,
                unit_id: id,
                unit_type_id: 2,
                level: 1,
                origin: mechcore_mcfr::UnitOrigin::Deployed { formation_id: id },
            });
        }
        let state = WorldSnapshot {
            statistics: formations
                .iter()
                .map(|f| mechcore_mcfr::DamageStatistics {
                    team_id: f.team_id,
                    recorder: mechcore_mcfr::RecorderKind::Formation,
                    recorder_id: f.formation_id,
                    damage: 0,
                    damage_real: 0,
                    damage_taken: 0,
                    kills: 0,
                })
                .collect(),
            formations,
            live_units: vec![unit(1, 0, 1), unit(2, 1, 2)],
            ..WorldSnapshot::default()
        };
        (state, identities)
    }

    #[test]
    fn same_tick_native_projectile_events_are_preserved_in_order() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("same-tick.mcfr");
        let (state, identities) = marksman_deployment();
        let formations = state.formations.clone();
        let mut capture = CaptureState::default();
        capture.unit_ids.insert(11, 1);
        capture.unit_ids.insert(22, 2);
        let traces = vec![
            NativeTrace::ProjectileReleased {
                projectile_id: 1,
                owner: 11,
                target: 22,
                skill_slot: Some(1),
                weapon_index: Some(4),
            },
            NativeTrace::Damage {
                source: Some(provenance::Cause::Known(ObjectRef::new(
                    ObjectKind::Unit,
                    1,
                ))),
                source_team_id: Some(0),
                target: ObjectRef::new(ObjectKind::Unit, 2),
                amount: 10,
                projectile: Some(ObjectRef::new(ObjectKind::Projectile, 1)),
                skill_slot: None,
            },
            NativeTrace::ProjectileRemoved {
                projectile_id: 1,
                owner: 11,
                target: 22,
                position: QVec3 { x: 1, y: 2, z: 0 },
                intercepted: false,
                absorbed_by: None,
                absorbed_by_pointer: None,
            },
        ];
        let events = transition_events(&traces, &capture).unwrap();
        let context = DurableContext {
            logic_step: Rational {
                numerator: 1,
                denominator: 20,
            },
            time_units_per_second: 2_000,
            combat_round: 1,
            match_seed: 7,
        };
        let layout = mechcore_document::parse_yaml(b"kind: layout\nseed: 7\nround: 1\nblue:\n  units:\n  - {name: marksman, index: 0, source: joined, position: {x: 0, y: -50}}\nred:\n  units:\n  - {name: marksman, index: 0, source: joined, position: {x: 0, y: -50}}\n").unwrap();
        let mut writer = mechcore_mcfr::McfrWriter::create(
            &path,
            mechcore_mcfr::Producer::Game,
            mechcore_document::game_build(),
            &context,
            &layout,
        )
        .unwrap();
        writer.append_tick(state, &events).unwrap();
        writer
            .finish(
                &mechcore_mcfr::Settlement {
                    formations,
                    teams: vec![
                        mechcore_mcfr::TeamSettlement {
                            retained_contraptions: Vec::new(),
                            score: 0,
                            team_id: 0,
                        },
                        mechcore_mcfr::TeamSettlement {
                            retained_contraptions: Vec::new(),
                            score: 0,
                            team_id: 1,
                        },
                    ],
                },
                &identities,
            )
            .unwrap();
        let reader = mechcore_mcfr::McfrReader::open(path).unwrap();
        let events = reader.events(1).unwrap();
        assert_eq!(events.events.len(), 3);
        assert!(matches!(
            events.events[0].payload,
            EventPayload::ProjectileReleased {
                skill_slot: Some(1),
                weapon_index: Some(4)
            }
        ));
        assert_eq!(
            events.events[1].source,
            Some(ObjectRef::new(ObjectKind::Unit, 1))
        );
        assert!(matches!(
            events.events[1].payload,
            EventPayload::Damage { amount: 10, .. }
        ));
        assert!(matches!(
            events.events[2].payload,
            EventPayload::ProjectileRemoved { .. }
        ));
    }

    #[test]
    fn unit_death_preserves_lethal_damage_source() {
        let source = ObjectRef::new(ObjectKind::Unit, 1);
        let mut capture = CaptureState::default();
        capture.object_teams.insert(source, 0);
        let traces = [NativeTrace::UnitDied {
            reason: UnitDeathReason::Combat,
            unit_id: 2,
            position: QVec3 { x: 1, y: 2, z: 3 },
            source: Some(provenance::Cause::Known(source)),
            source_team_id: Some(0),
        }];

        let events = transition_events(&traces, &capture).unwrap();

        assert_eq!(events.events.len(), 1);
        assert_eq!(events.events[0].source, Some(source));
        assert_eq!(events.events[0].source_team_id, Some(0));
        assert!(matches!(
            events.events[0].payload,
            EventPayload::UnitDied { .. }
        ));
    }
}
