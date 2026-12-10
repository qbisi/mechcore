//! Plays an MCFR recording back as a flat picture of the battlefield.
//!
//! A recording is read into a [`Timeline`], every object's life as tracks over
//! the ticks it lived, and written into one self-contained HTML page whose
//! script draws it: the map's towers, the constructions, the shields, each
//! unit as a top-down sprite drawn after the game's model of it, and the
//! projectiles between them. The page interpolates between ticks and animates
//! what the recording's events say happened, so a recording plays smoothly at
//! any speed and seeks to any moment.
//!
//! Nothing here decides anything about the fight: the page shows what the
//! recording holds, with optional simulator-reconstructed commander forecasts
//! supplied by the caller. A unit type the page has no sprite for is still drawn,
//! as a marked disc under its name.

mod arsenal;
mod deployment;
mod lead_in;
mod page;
mod roster;
mod timeline;
mod tower;
mod track;

pub use arsenal::{Arsenal, HeldItem, SkillSlot, arsenal, released as released_arsenal};
pub use deployment::{Deployment, DeploymentGeometry, StrikeForecast, StrikePoint};
pub use lead_in::{Change, LeadIn, LeadInEntry, LeadInFormation, Stance, lead_in};
pub use page::{LiveRoundMeta, live_page, live_page_json, match_page, page};
pub use roster::{RosterEntry, RosterTechnology, unit_roster, unit_roster_with};
pub use timeline::{
    Building, Core, Cue, DeploymentRegion, Error, Field, Officer, Pose, Projectile, Ref, SCHEMA,
    ScoreSource, Shield, Terrain, TerrainFrame, TerrainGrid, TerrainShape, Timeline, Underground,
    UndergroundTransition, UndergroundTransitionKind, Unit, timeline, timeline_with,
};
pub use tower::{TowerCards, TowerChoice, tower_cards, tower_cards_with};
pub use track::{Step, Track};
