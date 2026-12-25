//! Stateless Rust facade for battle rules, simulation, and timeline
//! projection.
//!
//! `mechcore-engine` collects the pure battle-engine capabilities shared by the
//! `mechcore` CLI and external Rust hosts (such as desktop Tauri applications),
//! anchored around [`MechEngine`] initialized from an explicit [`ModPack`]:
//!
//! - [`engine`]: top-level pack-bound [`MechEngine`] facade and [`PackInfo`];
//! - [`document`]: content-based document recognition and match projection;
//! - [`state`]: stateless deployment validation (`StateContext`), stateless
//!   round progression (`StateContext::advance`), and round-by-round 1v1 match
//!   progression (`MatchGame`);
//! - [`simulate`] and [`outcome`]: cancellable battle simulation, zero-tick
//!   deployment previews, and fight settlement extraction;
//! - [`timeline`]: HTML-free playback [`timeline::Timeline`] assembly from
//!   recordings, layouts, fights, matches, and optional external replays.

pub mod document;
pub mod engine;
pub mod error;
pub mod outcome;
pub mod side;
pub mod simulate;
pub mod state;
#[cfg(feature = "timeline")]
pub mod timeline;

pub use document::{DocumentKind, fight_to_json, identify, parse_layout, project_match, read_file};
pub use engine::{MechEngine, PackInfo};
pub use error::{Error, ErrorKind, Result};
#[cfg(feature = "pack-archive")]
pub use mechcore_document::{BundleReport, bundle_pack_dir};
pub use mechcore_document::{
    CompiledCatalog, Fight, Layout, ModPack, PROFILE_SCHEMA_VERSION, PackKind, PackManifest,
    PackProfile, ProfileError, ProfileErrorKind, ProfileOrigin, RemovedProfile, ResolvedProfile,
    StoredProfile,
    assets::{
        self, ASSETS_SCHEMA_VERSION, AnimSpec, AssetBundleKind, AssetBundleRef, AssetLayerInput,
        AssetRef, AssetsManifest, BuffVisualSpec, BuildingVisualSpec, DefaultsVisualSpec,
        I18nCatalog, I18nDomain, I18nEntry, I18nField, I18nLocaleTable, IconVisualSpec,
        LoadedAssets, ModelRef, ModifierVisualSpec, SkillBindingVisual, SkillVisualSpec,
        TechVisualSpec, UnitVisualSpec, VfxRef, interpolate_template, interpolate_template_value,
        interpolate_template_with, prettify_key,
    },
    r#match::{Action, Match, MatchFormat, TurnActions},
    pack_profile,
    rules::{
        self, BoardGeometry, ShopPrice, SideDeployer, battle_skill_area_legal,
        evaluate_match_result, formation_upgrade_price, unit_shop_price,
        validate_battle_skill_area,
    },
    standalone::StandaloneState,
};
pub use mechcore_simulation::SimulationCatalog;
pub use side::Side;
#[cfg(feature = "archive")]
pub use simulate::compare_recording_with;
pub use simulate::{
    ObservationOutput, ObservationPlan, Parallelism, Record, SimulationComparison,
    SimulationOptions, SimulationResult, fight_outcome_with, preview_layout_with,
    simulate_observed_with, simulate_recording_with, simulate_with,
};
pub use state::{
    ActActions, ActResult, AdvanceOptions, AdvanceResult, MatchGame, MatchOptions, StateContext,
    StatelessAdvance,
};
#[cfg(feature = "timeline")]
pub use timeline::{
    AppliedDeploymentSkill, AttackCycle, BuffSpan, Building, BuildingCategory, ComputedRound,
    ControlSpan, CustomStateSpan, Deployment, DeploymentGeometry, DeploymentSkillKind,
    EquippedItem, FollowTargetSpan, FormationTrack, NewContraption, Opening, OpeningAction,
    OpeningFormation, OpeningOrigin, OpeningReinforceChoice, OpeningSide, PersonalShieldTrack,
    PreemptiveSpan, PreparedSession, ProductionLineTrack, Projectile, Rebirth, RebirthSpan,
    RecoveredConstruction, RoundSpec, SCHEMA_VERSION, Shield, SkillPathKind, SkillRole,
    SkillSlotMeta, SkillSlotStatus, SkillStateSpan, SkillTargetSpan, SkillTiming, Stance,
    StatisticTrack, SweepStroke, TargetSpan, TeamSpan, Terrain, TickSpan, Timeline,
    TimelineBuilder, TimelineEvent, TimelineEventPayload, Unit, UnitSpan, WeaponRotationTrack,
    compute_round, compute_round_cancellable, prepare_session_with, timeline_from_recording_with,
};
