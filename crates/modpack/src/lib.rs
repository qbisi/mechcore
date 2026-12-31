//! Runtime `ModPack` v2 loader, typed rule & behavior schemas, overlay merge,
//! thin `assets/` container, and deterministic Q32.32 fixed-point math.
//!
//! `docs/spec/modpack/pack.md`, `docs/spec/modpack/unit.md`,
//! `docs/spec/modpack/skills.md`, and `docs/spec/modpack/fsm.md` define the
//! schemas and invariants owned by this crate.

pub mod assets;
pub mod behaviors;
pub mod compiled;
pub mod experience;
pub mod fixed;
pub mod maps;
#[cfg(test)]
mod maps_templates_tests;
pub(crate) mod pack;
#[cfg(feature = "archive-memory")]
pub(crate) mod pack_archive;
pub mod pack_profile;
pub mod pack_rules;
pub mod random;
pub mod reactor_damage;
pub mod skills;
#[cfg(test)]
mod structures_tests;
pub mod tactics;
pub mod targets;
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod testing;
pub mod types;
pub mod yaml;
#[cfg(test)]
mod yaml_tests;

pub use assets::{
    ASSETS_SCHEMA_VERSION, AssetLayerInput, AssetRef, AssetsManifest, LoadedAssets,
    MAX_ASSET_FILE_BYTES,
};
pub use behaviors::{
    BehaviorActionSpec, BehaviorCollapseReason, BehaviorDamageBasis, BehaviorDistanceMetric,
    BehaviorDomainRef, BehaviorEffect, BehaviorEmpPolicy, BehaviorGuardSpec, BehaviorHook,
    BehaviorMachineKind, BehaviorMachineSpec, BehaviorOverlaySpec, BehaviorOwnerKey,
    BehaviorParamType, BehaviorParamValue, BehaviorPreemptKind, BehaviorSet, BehaviorStartPhase,
    BehaviorStatOverlaySpec, BehaviorStateSpec, BehaviorTargetRef, BehaviorTemplate,
    BehaviorTemplateKind, BehaviorTemplateRef, BehaviorTemplateSpec, BehaviorTimerSlot,
    BehaviorTransitionSpec, BehaviorTrigger, BehaviorVisibility, CompareOp, CompiledBehavior,
    CompiledBehaviorAction, CompiledBehaviorBuff, CompiledBehaviorOverlay, CompiledBehaviorSet,
    CompiledBehaviorStatOverlay, CompiledBehaviorState, CompiledBehaviorTransition,
    CompiledDistanceRhs, CompiledGuard, CompiledMachineActionCall, CompiledMachineArg,
    CompiledMovementArrival, CompiledMovementCombat, CompiledMovementExposedAction,
    CompiledMovementMachine, CompiledMovementOverlays, CompiledMovementState,
    CompiledMovementTimer, CompiledMovementTransition, CompiledTransitionFrom, CompiledTrigger,
    MAX_MOVEMENT_EXPORTED_STATES, MAX_MOVEMENT_STATES, MachineActionParamSlot, MachineEventRef,
    MachineStateRef, MovementActionSpec, MovementArrivalSpec, MovementBehaviorTemplateSpec,
    MovementCombatSpec, MovementExposedActionSpec, MovementExposedOp, MovementMachineSpec,
    MovementOverlaySpec, MovementStatePhase, MovementStateSpec, MovementTransitionMode,
    MovementTransitionSpec, MovementTrigger, ParamRef, ParamSlot,
};
pub use compiled::{
    CompiledRules, CompiledSideModifier, ConstructionCatalogEntry, ContraptionCatalogEntry,
    InitOrderMetadata, InitOrderTech, LandedExtraWeaponPair, Named, StaticNames, TowerCardCatalog,
    TowerCardChoiceEntry, UnitCatalogEntry, UnitTimelineProfile,
};
pub use pack::{ModPack, PackKind, PackManifest, compute_fingerprint};
#[cfg(feature = "archive")]
pub use pack_archive::{
    BundleReport, PackInspection, bundle_pack_dir, bundle_pack_dir_with, extract_archive_to_dir,
    inspect_pack, inspect_pack_with, sha256_bytes, sha256_file,
};
#[cfg(feature = "archive-memory")]
pub use pack_archive::{MAX_ARCHIVE_ENTRIES, MAX_ARCHIVE_UNCOMPRESSED_BYTES, MAX_JSON_ENTRY_BYTES};
pub use pack_profile::{
    PROFILE_SCHEMA_VERSION, PackProfile, ProfileError, ProfileErrorKind, ProfileOrigin,
    RemovedProfile, ResolvedProfile, StoredProfile,
};
pub use pack_rules::{
    AliasesCatalog, BuffDuration, ContraptionKind, ModeResolvedIds, ModeRulesSpec,
    ModeSlugInventory, NativeIds, PACK_RULES_SCHEMA_VERSION, PackRules, ResolvedIds,
    SemanticBindings, SideModifierOrigin, SideModifierRef,
};
pub use types::{
    Category, Position, Rect, Region, Territory, UnitSize, grid_center_remainder, position_within,
    rect_within,
};
