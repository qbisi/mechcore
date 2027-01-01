//! Runtime `ModPack` v3 loader, dependency graph resolution, typed rule &
//! behavior schemas, thin `assets/` container, and deterministic Q32.32
//! fixed-point math.
//!
//! `docs/spec/modpack/pack.md`, `docs/spec/modpack/unit.md`,
//! `docs/spec/modpack/skills.md`, and `docs/spec/modpack/fsm.md` define the
//! schemas and invariants owned by this crate.

pub mod assets;
pub mod behaviors;
pub mod compiled;
pub mod experience;
pub mod fixed;
pub mod graph;
pub mod maps;
#[cfg(test)]
mod maps_templates_tests;
pub(crate) mod pack;
pub(crate) mod pack_archive;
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
    ASSETS_MANIFEST_REL_PATH, ASSETS_SCHEMA_VERSION, AssetLayerInput, AssetRef, AssetsManifest,
    LoadedAssets, MAX_ASSET_FILE_BYTES,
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
    MachineStateRef, MovementActionSpec, MovementArrivalSpec, MovementCombatSpec,
    MovementExposedActionSpec, MovementExposedOp, MovementMachineSpec, MovementOverlaySpec,
    MovementStatePhase, MovementStateSpec, MovementTransitionMode, MovementTransitionSpec,
    MovementTrigger, ParamRef, ParamSlot,
};
pub use compiled::{
    CompiledRules, CompiledSideModifier, ConstructionCatalogEntry, ContraptionCatalogEntry,
    InitOrderMetadata, InitOrderTech, LandedExtraWeaponPair, Named, StaticNames, TowerCardCatalog,
    TowerCardChoiceEntry, UnitCatalogEntry, UnitTimelineProfile,
};
pub use graph::{
    GitHubPackageRef, GitHubSource, LoadedManifestInfo, MAX_GRAPH_DEPTH, MAX_GRAPH_PACKAGES,
    ManifestLoader, PackageGraph, PackageNode, PackageRef, is_valid_package_id,
    validate_package_id, validate_subdir,
};
pub use pack::{
    ModPack, PACK_SCHEMA_VERSION, PackManifest, compute_fingerprint, read_manifest_info,
    read_manifest_info_zip,
};
pub use pack_archive::{MAX_ARCHIVE_ENTRIES, MAX_ARCHIVE_UNCOMPRESSED_BYTES, MAX_JSON_ENTRY_BYTES};
pub use pack_archive::{
    PackInspection, ZipSource, extract_archive_to_dir, inspect_pack, inspect_pack_with,
    split_zip_path,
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
