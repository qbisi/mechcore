//! Plays an MCFR recording back in a top-down or 3D battlefield view.
//!
//! Pure timeline data types and projection live in [`mechcore_engine::timeline`].
//! This crate carries offline and live HTML page assembly along with embedded
//! web presentation assets.

mod arsenal;
mod page;
mod roster;

use std::{collections::BTreeMap, sync::OnceLock};

use mechcore_document::CompiledCatalog;
use mechcore_mcfr::{Recording, UnitPose};

pub use mechcore_engine::timeline::arsenal::arsenal;
pub use mechcore_engine::timeline::{
    AppliedDeploymentSkill, Arsenal, AttackCycle, BuffSpan, Building, BuildingCategory,
    ControlSpan, Core, Deployment, DeploymentGeometry, DeploymentRegion, DeploymentSkillKind,
    EquippedItem, Error, Field, FollowTargetSpan, FormationTrack, HeldItem, NewContraption,
    Officer, Opening, OpeningAction, OpeningFormation, OpeningOrigin, OpeningReinforceChoice,
    OpeningSide, PersonalShieldTrack, Pose, ProductionLineTrack, Projectile, Rebirth, RebirthSpan,
    RecoveredConstruction, RosterEntry, RosterTechnology, SCHEMA, ScoreSource, Shield,
    SkillPathKind, SkillRole, SkillSlot, SkillSlotMeta, SkillSlotStatus, SkillStateSpan,
    SkillTargetSpan, Stance, StatisticTrack, Step, TargetSpan, TeamSpan, Terrain, TerrainFrame,
    TerrainGrid, TerrainShape, Timeline, TimelineEvent, TimelineEventPayload, TowerCards,
    TowerChoice, Track, Underground, UndergroundTransition, UndergroundTransitionKind, Unit,
    UnitSpan, WeaponRotationTrack, opening_from_layout, opening_from_match, placement_stance,
    released_arsenal_with, tower_cards_with, tower_cards_with_opening, unit_roster_with,
};
pub use page::{LiveRoundMeta, live_page, live_page_json, match_page, page};

/// Enriches a [`Timeline`]'s `cores[].officers` with the embedded English
/// effect descriptions from `web/officers.json` for HTML page rendering.
///
/// # Errors
///
/// Returns an error if `web/officers.json` cannot be deserialized.
pub fn enrich_officers(timeline: &mut Timeline) -> Result<(), Error> {
    let descriptions = officer_descriptions()?;
    for core in &mut timeline.cores {
        for officer in &mut core.officers {
            if let Some(entry) = descriptions.get(&officer.id) {
                officer.name.clone_from(&entry.name);
                officer.effect.clone_from(&entry.effect);
            } else if officer.effect.is_empty() {
                officer.effect = "Description unavailable".into();
            }
        }
    }
    Ok(())
}

/// Builds a [`Timeline`] using the embedded catalog and enriches officer effect
/// descriptions for HTML playback.
///
/// # Errors
///
/// Propagates [`mechcore_engine::timeline::timeline`] and officer description errors.
pub fn timeline(
    recording: &dyn Recording,
    poses: Option<&[(u32, UnitPose)]>,
) -> Result<Timeline, Error> {
    let mut tl = mechcore_engine::timeline::timeline(recording, poses)?;
    enrich_officers(&mut tl)?;
    Ok(tl)
}

/// Builds a [`Timeline`] against `catalog` and enriches officer effect
/// descriptions for HTML playback.
///
/// # Errors
///
/// Propagates [`mechcore_engine::timeline::timeline_with`] and officer description errors.
pub fn timeline_with(
    catalog: &CompiledCatalog,
    recording: &dyn Recording,
    poses: Option<&[(u32, UnitPose)]>,
) -> Result<Timeline, Error> {
    let mut tl = mechcore_engine::timeline::timeline_with(catalog, recording, poses)?;
    enrich_officers(&mut tl)?;
    Ok(tl)
}

fn officer_descriptions() -> Result<&'static BTreeMap<i32, Officer>, Error> {
    static OFFICERS: OnceLock<Result<BTreeMap<i32, Officer>, String>> = OnceLock::new();
    OFFICERS
        .get_or_init(|| {
            serde_json::from_str(include_str!("../web/officers.json"))
                .map_err(|error| format!("cannot read officer descriptions: {error}"))
        })
        .as_ref()
        .map_err(|message| Error::from(message.clone()))
}
